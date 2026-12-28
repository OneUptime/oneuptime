//! The launch check writes to a customer's cloud, so it is held to the letter: to what real clouds
//! were asked and what was said of them (`packages/Common/Tests/Fixtures/OpenStack/*/checks`), and,
//! on a cloud that keeps what it was given, to leaving nothing behind and touching nothing that is
//! not its own, whichever of its requests goes wrong.

use super::*;
use crate::openstack::transport::{OpenStackHttpRequest, OpenStackHttpResponse};
use crate::openstack::types::{
    OpenStackCredential, OpenStackLifecycleCheckOptions, OSPROFILER_TRACE_INFO_HEADER,
};
use async_trait::async_trait;
use std::collections::VecDeque;
use std::error::Error;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::{fs, mem};

const RECORDINGS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../packages/Common/Tests/Fixtures/OpenStack"
);
const CHECK_KEY: &str = "0123456789ab";
const SECRET: &str = "a-secret-for-keystone-alone";
const PROFILER_KEY: &str = "a-key-that-only-signs";
const INTERVAL_IN_MINUTES: u64 = 30;

/// A clock that a wait moves on by itself.
#[derive(Debug, Default)]
struct Clock(AtomicI64);

#[async_trait]
impl OpenStackClock for Clock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }

    async fn sleep(&self, milliseconds: u64) {
        let wait = i64::try_from(milliseconds).unwrap_or_default();
        self.0.fetch_add(wait, Ordering::SeqCst);
    }

    fn random(&self) -> f64 {
        0.5
    }
}

fn job() -> OpenStackLifecycleCheckJob {
    OpenStackLifecycleCheckJob {
        open_stack_cloud_check_id: "check-1".to_string(),
        open_stack_cloud_id: "cloud-1".to_string(),
        cloud_name: "Berlin".to_string(),
        auth_url: "https://openstack.example/identity".to_string(),
        regions: vec!["RegionOne".to_string()],
        endpoint_interface: "public".to_string(),
        trusted_certificate_fingerprints: Vec::new(),
        settings_version: 1,
        credential: credential(),
        interval_in_minutes: INTERVAL_IN_MINUTES,
        check_key: CHECK_KEY.to_string(),
        expected_project_name: "oneuptime-checks".to_string(),
        pinned_project_id: None,
        options: OpenStackLifecycleCheckOptions {
            is_floating_ip_enabled: true,
            is_volume_enabled: true,
            ..OpenStackLifecycleCheckOptions::default()
        },
        os_profiler_key: Some(PROFILER_KEY.to_string()),
        is_sweep_only: false,
    }
}

fn credential() -> OpenStackCredential {
    OpenStackCredential::ApplicationCredential {
        id: "check-credential".to_string(),
        secret: SECRET.to_string(),
    }
}

/// What a check runs with on `cloud`: `run` is what tells this run's names from another's, and
/// `traces` are the ids of what it signs.
fn deps_of<T: OpenStackTransport + 'static>(
    cloud: &Arc<T>,
    clock: &Arc<Clock>,
    run: &str,
    traces: Vec<String>,
) -> OpenStackCheckDeps {
    let transport = Arc::clone(cloud);
    let run = run.to_string();
    let traces = Mutex::new(VecDeque::from(traces));
    OpenStackCheckDeps {
        resolve: Arc::new(|_| Box::pin(async { Ok(vec![IpAddr::from([192, 0, 2, 10])]) })),
        create_transport: Arc::new(move |_, _, _| transport.clone()),
        clock: Arc::clone(clock) as Arc<dyn OpenStackClock>,
        ping: Arc::new(|_, _| Box::pin(async { true })),
        random_hex: Arc::new(move |_| run.clone()),
        random_uuid: Arc::new(move || traces.lock().pop_front().unwrap_or_default()),
        backoff: Arc::new(OpenStackBackoffMemory::default()),
        user_agent: "OneUptime-Probe/test".to_string(),
        report_retry_delay: Duration::from_millis(1),
    }
}

fn answer(status: u16, body: &Value) -> OpenStackHttpResponse {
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

/// What a request asks for, as the recordings write it down: its method, path and query.
fn asked(request: &OpenStackHttpRequest) -> String {
    let address = Url::parse(&request.url);
    let place = address.as_ref().map_or_else(
        |_| request.url.clone(),
        |url| match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_string(),
        },
    );
    format!("{} {place}", request.method)
}

/// What was asked of a real cloud, whether it was signed for its profiler, when, and the answer.
#[derive(Debug, Clone)]
struct Call {
    asked: String,
    is_signed: bool,
    at: i64,
    status: u16,
    answer: Value,
}

type ToldAnswers = (Vec<(String, bool)>, Vec<(String, bool)>);

/// A real cloud that says again what it said. Its clock is the one of that day.
#[derive(Debug)]
struct Recording {
    calls: Vec<Call>,
    left: Mutex<Vec<Call>>,
    asked: Mutex<Vec<(String, bool)>>,
    clock: Arc<Clock>,
}

impl Recording {
    /// The calls of `folder`, on a clock that says `started_at` at the first of them.
    fn load(folder: &Path, started_at: &str) -> Result<Arc<Self>, Box<dyn Error>> {
        let time = |text: &str| DateTime::parse_from_rfc3339(text).map(|at| at.timestamp_millis());
        let mut calls = Vec::new();
        for line in fs::read_to_string(folder.join("requests.jsonl"))?.lines() {
            let call: Value = serde_json::from_str(line)?;
            let text = |key: &str| call[key].as_str().unwrap_or_default();
            calls.push(Call {
                asked: format!("{} {}", text("method"), text("path")),
                is_signed: call["isSigned"] == true,
                at: time(text("at"))?,
                status: u16::try_from(call["status"].as_u64().ok_or("no status")?)?,
                answer: serde_json::from_str(text("answer")).unwrap_or_default(),
            });
        }
        // Some of these runs were made on a clock that was put forward.
        let started_at = time(started_at)?;
        let first = calls.first().ok_or("a recording without a call")?.at;
        for call in &mut calls {
            call.at += started_at - first;
        }
        Ok(Arc::new(Self {
            left: Mutex::new(calls.clone()),
            calls,
            asked: Mutex::default(),
            clock: Arc::new(Clock(AtomicI64::new(started_at))),
        }))
    }

    /// What was asked now, and what was asked then.
    fn told(&self) -> ToldAnswers {
        let then = self.calls.iter();
        let then = then.map(|call| (call.asked.clone(), call.is_signed));
        (self.asked.lock().clone(), then.collect())
    }
}

#[async_trait]
impl OpenStackTransport for Recording {
    async fn send(
        &self,
        request: OpenStackHttpRequest,
    ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
        let asked = asked(&request);
        let is_signed = request.headers.contains_key(OSPROFILER_TRACE_INFO_HEADER);
        self.asked.lock().push((asked.clone(), is_signed));
        let mut left = self.left.lock();
        let Some(at) = left.iter().position(|call| call.asked == asked) else {
            return Ok(answer(404, &json!({ "error": "nobody asked this" })));
        };
        let call = left.remove(at);
        self.clock.0.fetch_max(call.at, Ordering::SeqCst);
        Ok(answer(call.status, &call.answer))
    }
}

/// A report without what no two runs share: when it was, how long each step took, and the peer
/// certificates (which a replayed recording of HTTP payloads does not carry).
fn without_times(mut report: Value) -> Value {
    match &mut report {
        Value::Object(fields) => {
            fields.retain(|key, _| {
                !["durationInMs", "startedAt", "finishedAt", "certificates"].contains(&key.as_str())
            });
            for field in fields.values_mut() {
                *field = without_times(mem::take(field));
            }
        }
        Value::Array(items) => {
            for item in items {
                *item = without_times(mem::take(item));
            }
        }
        _ => {}
    }
    report
}

#[tokio::test]
async fn a_check_asks_a_real_cloud_the_same_and_says_the_same_of_it() -> Result<(), Box<dyn Error>>
{
    let mut compared = 0;
    for release in ["gazpacho-ovs", "hibiscus-ovn"] {
        for scene in fs::read_dir(Path::new(RECORDINGS).join(release).join("checks"))? {
            let folder = scene?.path();
            // The run that was killed has no report.
            let Ok(report) = fs::read_to_string(folder.join("report.json")) else {
                continue;
            };
            let report: Value = serde_json::from_str(&report)?;
            let scene = folder.file_name().unwrap_or_default().to_string_lossy();
            let scene = format!("{release}, {scene}");
            let first = if report.is_array() {
                &report[0]
            } else {
                &report
            };
            let started_at = first["startedAt"]
                .as_str()
                .ok_or("a report without its start")?;
            let recording = Recording::load(&folder, started_at)?;
            let run = first["runId"].as_str().and_then(|id| id.split_once('-'));
            let run = run.map_or("000000", |(_, random)| random);
            let steps = first["steps"].as_array().into_iter().flatten();
            let traces = steps.filter_map(|step| step["traceId"].as_str().map(str::to_string));
            let traces: Vec<String> = traces.collect();
            let job = OpenStackLifecycleCheckJob {
                os_profiler_key: (!traces.is_empty()).then(|| PROFILER_KEY.to_string()),
                ..job()
            };
            let deps = deps_of(&recording, &recording.clock, run, traces);

            let (now, (mut asked, mut then)) = if report.is_array() {
                let runs = run_openstack_lifecycle_check(&job, &deps).await;
                (serde_json::to_value(runs)?, recording.told())
            } else {
                let api_job = OpenStackApiCheckJob {
                    open_stack_cloud_check_id: job.open_stack_cloud_check_id,
                    open_stack_cloud_id: job.open_stack_cloud_id,
                    cloud_name: job.cloud_name,
                    auth_url: job.auth_url,
                    regions: job.regions,
                    endpoint_interface: job.endpoint_interface,
                    trusted_certificate_fingerprints: job.trusted_certificate_fingerprints,
                    interval_in_minutes: 5,
                    settings_version: job.settings_version,
                    credential: job.credential,
                };
                let result = run_openstack_api_check(&api_job, &deps).await;
                (serde_json::to_value(result)?, recording.told())
            };
            if !report.is_array() {
                // It asks every service at once.
                asked.sort();
                then.sort();
            }
            assert_eq!(asked, then, "{scene}");
            assert_eq!(without_times(now), without_times(report), "{scene}");
            compared += 1;
        }
    }
    assert!(compared >= 28, "{compared} runs were compared");
    Ok(())
}

/// What goes wrong with a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    /// The service answers that it failed, and did nothing.
    Refused,
    /// The request never arrives.
    Unreached,
    /// It is done, and nobody hears of it.
    Unheard,
    /// The probe is gone: nothing it asks is answered from here on.
    Killed,
}

/// A thing in the cloud.
#[derive(Debug, Clone)]
struct Thing {
    kind: &'static str,
    name: String,
    project: String,
    status: &'static str,
    /// The server a volume is attached to.
    server: Option<String>,
}

/// A cloud that keeps what it is given until it is told to delete it.
#[derive(Debug)]
struct Cloud {
    things: Mutex<BTreeMap<String, Thing>>,
    asked: Mutex<Vec<OpenStackHttpRequest>>,
    /// Which of its requests goes wrong, counted from the first, and how.
    fault: Mutex<Option<(usize, Fault)>>,
    count: AtomicUsize,
    is_gone: AtomicBool,
}

const OWN_PROJECT: &str = "project-of-the-check";
const HOST: &str = "https://openstack.example";

impl Cloud {
    /// A cloud with things of others in it, some of them called almost as the check calls its own.
    fn new(fault: Option<(usize, Fault)>) -> Arc<Self> {
        let old = "20200101000000-abcdef";
        let others = [
            ("servers", "web-1".to_string(), OWN_PROJECT),
            ("volumes", "data".to_string(), OWN_PROJECT),
            ("security-groups", "default".to_string(), OWN_PROJECT),
            (
                "servers",
                format!("oneuptime-check-{CHECK_KEY}-{old}-server"),
                "another",
            ),
            (
                "servers",
                format!("oneuptime-check-ffffffffffff-{old}-server"),
                OWN_PROJECT,
            ),
            (
                "servers",
                format!("oneuptime-check-{CHECK_KEY}-{old}-server-2"),
                OWN_PROJECT,
            ),
            (
                "volumes",
                format!("oneuptime-check-{CHECK_KEY}-{old}-server"),
                OWN_PROJECT,
            ),
            (
                "floatingips",
                format!("copy of oneuptime-check-{CHECK_KEY}-{old}-fip"),
                OWN_PROJECT,
            ),
        ];
        let things = others
            .into_iter()
            .enumerate()
            .map(|(at, (kind, name, project))| {
                let thing = Thing {
                    kind,
                    name,
                    project: project.to_string(),
                    status: if kind == "servers" {
                        "ACTIVE"
                    } else {
                        "available"
                    },
                    server: None,
                };
                (format!("other-{at}"), thing)
            });
        Arc::new(Self {
            things: Mutex::new(things.collect()),
            asked: Mutex::default(),
            fault: Mutex::new(fault),
            count: AtomicUsize::default(),
            is_gone: AtomicBool::default(),
        })
    }

    /// The names of what the check made and is still there, and how many things of others are.
    fn left(&self) -> (Vec<String>, usize) {
        let things = self.things.lock();
        let own = things.iter().filter(|(id, _)| !id.starts_with("other-"));
        let own: Vec<String> = own.map(|(_, thing)| thing.name.clone()).collect();
        let others = things.len() - own.len();
        (own, others)
    }

    /// What became of a thing since it was last looked at: the cloud works on in between.
    fn move_on(things: &mut BTreeMap<String, Thing>, id: &str) {
        let Some(thing) = things.get_mut(id) else {
            return;
        };
        thing.status = match thing.status {
            "BUILD" => "ACTIVE",
            "creating" | "detaching" => "available",
            "attaching" => "in-use",
            "deleting" => {
                things.remove(id);
                return;
            }
            settled => settled,
        };
        if thing.status == "available" {
            thing.server = None;
        }
    }

    fn row(id: &str, thing: &Thing) -> Value {
        let attachments: Vec<Value> = thing
            .server
            .iter()
            .map(|server| json!({ "server_id": server }))
            .collect();
        json!({
            "id": id,
            "name": thing.name,
            "description": thing.name,
            "status": thing.status,
            "tenant_id": thing.project,
            "attachments": attachments,
        })
    }

    fn make(&self, kind: &'static str, request: &OpenStackHttpRequest) -> OpenStackHttpResponse {
        let sent = request.body.as_deref().unwrap_or_default();
        let sent: Value = serde_json::from_str(sent).unwrap_or_default();
        let (key, status, state) = match kind {
            "servers" => ("server", 202, "BUILD"),
            "volumes" => ("volume", 202, "creating"),
            "floatingips" => ("floatingip", 201, "ACTIVE"),
            _ => ("security_group", 201, "ACTIVE"),
        };
        let name = if kind == "floatingips" {
            "description"
        } else {
            "name"
        };
        let thing = Thing {
            kind,
            name: sent[key][name].as_str().unwrap_or_default().to_string(),
            project: OWN_PROJECT.to_string(),
            status: state,
            server: None,
        };
        let mut things = self.things.lock();
        let id = format!("{key}-{}", self.count.load(Ordering::SeqCst));
        let mut row = Self::row(&id, &thing);
        row["floating_ip_address"] = json!("203.0.113.7");
        things.insert(id, thing);
        let mut body = json!({});
        body[key] = row;
        answer(status, &body)
    }

    fn delete(&self, kind: &str, id: &str) -> OpenStackHttpResponse {
        let mut things = self.things.lock();
        let holds_group = things.values().any(|thing| {
            thing.kind == "servers"
                && thing.name.replace("-server", "-sg") == Self::name(&things, id)
        });
        let Some(thing) = things.get_mut(id).filter(|thing| thing.kind == kind) else {
            return answer(404, &json!({ "message": "It is not here." }));
        };
        match kind {
            "security-groups" if holds_group => {
                return answer(409, &json!({ "message": "A port still uses it." }));
            }
            "volumes" if ["in-use", "attaching"].contains(&thing.status) => {
                return answer(400, &json!({ "message": "It is still attached." }));
            }
            "volumes" => thing.status = "deleting",
            "servers" => {
                thing.status = "deleting";
                // Nova lets go of what was attached to it.
                for volume in things.values_mut() {
                    if volume.server.as_deref() == Some(id) {
                        volume.status = "detaching";
                    }
                }
            }
            _ => {
                things.remove(id);
            }
        }
        answer(204, &Value::Null)
    }

    fn name(things: &BTreeMap<String, Thing>, id: &str) -> String {
        things
            .get(id)
            .map(|thing| thing.name.clone())
            .unwrap_or_default()
    }

    fn list(&self, kind: &str, key: &str) -> OpenStackHttpResponse {
        let mut things = self.things.lock();
        let ids: Vec<String> = things.keys().cloned().collect();
        for id in ids {
            Self::move_on(&mut things, &id);
        }
        let rows = things.iter().filter(|(_, thing)| thing.kind == kind);
        let rows: Vec<Value> = rows.map(|(id, thing)| Self::row(id, thing)).collect();
        let mut body = json!({});
        body[key] = json!(rows);
        answer(200, &body)
    }

    fn token() -> OpenStackHttpResponse {
        let service = |kind: &str, path: &str| {
            json!({ "type": kind, "name": kind, "endpoints": [
                { "interface": "public", "region_id": "RegionOne", "url": format!("{HOST}/{path}") },
            ] })
        };
        let catalog = [
            service("compute", "compute/v2.1"),
            service("network", "networking"),
            service("block-storage", "volume/v3"),
            service("image", "image"),
        ];
        let token = json!({ "token": {
            "expires_at": "2099-01-01T00:00:00.000000Z",
            "project": { "id": OWN_PROJECT, "name": "oneuptime-checks" },
            "roles": [{ "id": "role-member", "name": "member" }],
            "catalog": catalog,
        } });
        answer(201, &token)
    }

    /// What the cloud does with a request, and what it answers.
    fn answer_to(&self, request: &OpenStackHttpRequest) -> OpenStackHttpResponse {
        let asked = asked(request);
        let (method, place) = asked.split_once(' ').unwrap_or_default();
        let path = place.split('?').next().unwrap_or_default();
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let one = |id: &str, key: &str| {
            let mut things = self.things.lock();
            Self::move_on(&mut things, id);
            things.get(id).map_or_else(
                || answer(404, &json!({ "message": "It is not here." })),
                |thing| {
                    let mut body = json!({});
                    body[key] = Self::row(id, thing);
                    answer(200, &body)
                },
            )
        };
        match (method, parts.as_slice()) {
            ("POST", [.., "auth", "tokens"]) => Self::token(),
            ("GET", ["networking", _, "agents"]) => answer(200, &json!({ "agents": [] })),
            ("GET", ["identity", _, "projects"] | ["compute", _, "os-hypervisors"]) => {
                answer(403, &json!({ "message": "Not for a member." }))
            }
            ("GET", ["compute", _, "servers", "detail"]) => self.list("servers", "servers"),
            ("GET", ["volume", _, "volumes", "detail"]) => self.list("volumes", "volumes"),
            ("GET", ["networking", _, "floatingips"]) => self.list("floatingips", "floatingips"),
            ("GET", ["networking", _, "security-groups"]) => {
                self.list("security-groups", "security_groups")
            }
            ("GET", ["compute", _, "flavors", "detail"]) => {
                let flavor =
                    json!({ "id": "small", "name": "small", "ram": 128, "disk": 1, "vcpus": 1 });
                answer(200, &json!({ "flavors": [flavor] }))
            }
            ("GET", ["image", _, "images"]) => {
                let image = json!({ "id": "cirros", "name": "cirros", "size": 1024 });
                answer(200, &json!({ "images": [image] }))
            }
            ("GET", ["networking", _, "networks"]) => {
                let inside =
                    json!({ "id": "inside", "subnets": ["one"], "project_id": OWN_PROJECT });
                let outside = json!({ "id": "outside", "router:external": true });
                answer(200, &json!({ "networks": [inside, outside] }))
            }
            ("GET", ["networking", _, "ports"]) => {
                answer(200, &json!({ "ports": [{ "id": "port-1" }] }))
            }
            ("GET", ["compute", _, "servers", id]) => one(id, "server"),
            ("GET", ["volume", _, "volumes", id]) => one(id, "volume"),
            ("GET", ["networking", _, "floatingips", id]) => one(id, "floatingip"),
            ("POST", ["compute", _, "servers"]) => self.make("servers", request),
            ("POST", ["volume", _, "volumes"]) => self.make("volumes", request),
            ("POST", ["networking", _, "floatingips"]) => self.make("floatingips", request),
            ("POST", ["networking", _, "security-groups"]) => self.make("security-groups", request),
            ("POST", ["networking", _, "security-group-rules"]) => answer(201, &json!({})),
            (change, ["compute", _, "servers", server, "os-volume_attachments", rest @ ..]) => {
                let sent = request.body.as_deref().unwrap_or_default();
                let sent: Value = serde_json::from_str(sent).unwrap_or_default();
                let volume = sent["volumeAttachment"]["volumeId"].as_str();
                let mut things = self.things.lock();
                let volume = rest.first().copied().or(volume).unwrap_or_default();
                let Some(volume) = things.get_mut(volume) else {
                    return answer(404, &json!({ "message": "It is not here." }));
                };
                if change == "POST" {
                    volume.status = "attaching";
                    volume.server = Some((*server).to_string());
                } else {
                    volume.status = "detaching";
                }
                answer(202, &json!({}))
            }
            ("DELETE", [_, _, kind, id]) => self.delete(kind, id),
            _ => answer(404, &json!({ "message": "It is not here." })),
        }
    }
}

#[async_trait]
impl OpenStackTransport for Cloud {
    async fn send(
        &self,
        request: OpenStackHttpRequest,
    ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
        let number = self.count.fetch_add(1, Ordering::SeqCst) + 1;
        self.asked.lock().push(request.clone());
        let fault = self
            .fault
            .lock()
            .filter(|(at, _)| *at == number)
            .map(|(_, fault)| fault);
        if fault == Some(Fault::Killed) {
            self.is_gone.store(true, Ordering::SeqCst);
        }
        if self.is_gone.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        let reset = || OpenStackTransportError::ConnectionFailed {
            code: "ECONNRESET".to_string(),
            message: "connection reset".to_string(),
        };
        match fault {
            Some(Fault::Refused) => Ok(answer(500, &json!({ "message": "Something failed." }))),
            Some(Fault::Unreached) => Err(reset()),
            Some(Fault::Unheard) => {
                self.answer_to(&request);
                Err(reset())
            }
            Some(Fault::Killed) | None => Ok(self.answer_to(&request)),
        }
    }
}

/// Whichever request of a run goes wrong, and however: what the check made is gone after the run, or
/// the run says that something is left and a later one takes it away. What is not the check's own is
/// never touched, whatever it is called.
#[tokio::test(start_paused = true)]
async fn whatever_goes_wrong_a_check_leaves_nothing_and_touches_nothing_else(
) -> Result<(), Box<dyn Error>> {
    let clock = || Arc::new(Clock(AtomicI64::new(1_793_860_800_000)));
    let whole = Cloud::new(None);
    let (_, others) = whole.left();
    let runs =
        run_openstack_lifecycle_check(&job(), &deps_of(&whole, &clock(), "000001", vec![])).await;
    assert_eq!(runs[0].status, "Succeeded", "{runs:?}");
    assert_eq!(whole.left(), (vec![], others));
    let total = whole.asked.lock().len();
    assert!(total > 30, "{total} requests");

    for number in 1..=total {
        for fault in [
            Fault::Refused,
            Fault::Unreached,
            Fault::Unheard,
            Fault::Killed,
        ] {
            let what = format!("request {number} {fault:?}");
            let cloud = Cloud::new(Some((number, fault)));
            let clock = clock();
            let deps = deps_of(&cloud, &clock, "000001", vec![]);
            let job = job();
            let run = run_openstack_lifecycle_check(&job, &deps);
            let runs = tokio::time::timeout(Duration::from_secs(3600), run).await;
            assert_eq!(runs.is_err(), fault == Fault::Killed, "{what}");
            let (left, _) = cloud.left();
            if let Ok(runs) = runs {
                let run = &runs[0];
                // Beside what it says of the project's other servers.
                let mut warnings = run.warnings.iter();
                let is_warned = warnings.any(|warning| !warning.contains("also holds"));
                let says_so = run.leftover_count > 0 || is_warned;
                assert!(
                    left.is_empty() || says_so,
                    "{what}: {left:?} is left, and {run:?}"
                );
                let text = serde_json::to_string(&runs)?;
                for secret in [SECRET, PROFILER_KEY, "a-token"] {
                    assert!(!text.contains(secret), "{what}: {secret} is in its report");
                }
            }

            // Two intervals later, on a cloud that is well again.
            *cloud.fault.lock() = None;
            cloud.is_gone.store(false, Ordering::SeqCst);
            clock.sleep((2 * INTERVAL_IN_MINUTES + 2) * 60_000).await;
            let later = deps_of(&cloud, &clock, "000002", vec![]);
            let runs = run_openstack_lifecycle_check(&job, &later).await;
            assert_eq!(runs[0].status, "Succeeded", "{what}: {runs:?}");
            assert_eq!(
                cloud.left(),
                (vec![], others),
                "{what}: a later run clears it"
            );

            for request in cloud.asked.lock().iter() {
                let asked = asked(request);
                let is_write = !asked.starts_with("GET ");
                let of_another = asked.contains("other-")
                    || request
                        .body
                        .as_ref()
                        .is_some_and(|body| body.contains("other-"));
                assert!(!(is_write && of_another), "{what}: {asked}");
                let is_wide = ["all_tenants", "tenant_id", "project_id", "another"];
                assert!(
                    !is_wide.iter().any(|word| asked.contains(word)),
                    "{what}: {asked}"
                );
                let has_secret = request
                    .body
                    .as_ref()
                    .is_some_and(|body| body.contains(SECRET));
                assert_eq!(
                    has_secret,
                    asked.ends_with("/auth/tokens"),
                    "{what}: {asked}"
                );
            }
        }
    }
    Ok(())
}
