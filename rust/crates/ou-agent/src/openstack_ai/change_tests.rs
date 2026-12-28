//! What a change does with the cloud's answers, and what the agent says of it (Node's
//! `OpenStackExecutorChanges.test.ts`), against a fake cloud.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use ou_resource_policy::openstack::{read_openstack_change_reach, OpenStackChangeReach};
use parking_lot::Mutex;
use serde_json::json;
use tokio::net::TcpListener;

use super::*;
use crate::resource_ai::tokenize_resource_command;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FIRST: &str = "11111111-1111-4111-8111-111111111111";
const SECOND: &str = "22222222-2222-4222-8222-222222222222";
const THIRD: &str = "33333333-3333-4333-8333-333333333333";
const PAYMENTS: &str = "9aee824cac87464292adffc328de1662";
const RESEARCH: &str = "d63a8b7c2f0c4d1e8a6b4f3e2d1c0b9a";
const HOST: &str = "compute-01";

/// What Nova does with a change.
#[derive(Clone, Copy)]
enum Nova {
    Accepts,
    Refuses(u16, &'static str),
    /// Takes the request and says nothing.
    Hangs,
    /// Is not there.
    IsDown,
}

/// A cloud of two regions, "one" and "two", with the same three instances on the same host.
#[derive(Clone)]
struct Cloud {
    url: String,
    /// What it does with a change of the second instance.
    of_second: Nova,
    host_state: &'static str,
    /// Whether it shows one instance to the agent's read credential, or only its list.
    shows_one: bool,
    /// The changes it was asked for: of which region, and what.
    asked: Arc<Mutex<Vec<(String, String)>>>,
}

type Answer = (StatusCode, Json<Value>);

impl Cloud {
    async fn start(of_second: Nova) -> std::io::Result<Self> {
        Self::start_with(of_second, "down", true).await
    }

    async fn start_with(
        of_second: Nova,
        host_state: &'static str,
        shows_one: bool,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let cloud = Self {
            url: format!("http://{}", listener.local_addr()?),
            of_second,
            host_state,
            shows_one,
            asked: Arc::default(),
        };
        let nova = Router::new()
            .route("/servers/detail", get(Self::servers))
            .route("/servers/{id}", get(Self::server))
            .route("/servers/{id}/action", post(Self::change))
            .route("/os-services", get(Self::services))
            .route("/os-services/enable", put(Self::enable));
        let app = Router::new()
            .route("/identity/v3/auth/tokens", post(Self::log_in))
            .route("/identity/v3/projects/{id}", get(Self::project))
            .route("/network/v2.0/agents/{id}", get(Self::network_agent))
            .nest("/{region}/compute/v2.1", nova)
            .with_state(cloud.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(cloud)
    }

    async fn log_in(
        State(cloud): State<Self>,
        Json(body): Json<Value>,
    ) -> (StatusCode, [(&'static str, &'static str); 1], Json<Value>) {
        let credential = body.pointer("/auth/identity/application_credential/id");
        let is_write = credential == Some(&json!("write-cred-id"));
        // Nothing listens on port 1.
        let nova = if is_write && matches!(cloud.of_second, Nova::IsDown) {
            "http://127.0.0.1:1".to_string()
        } else {
            cloud.url.clone()
        };
        let everywhere = |url_of: &dyn Fn(&str) -> String| {
            let endpoints: Vec<Value> = ["two", "one"]
                .iter()
                .map(|region| json!({ "interface": "public", "region_id": region, "url": url_of(region) }))
                .collect();
            json!(endpoints)
        };
        let catalog = json!({ "token": { "catalog": [
            { "type": "compute", "endpoints": everywhere(&|region| format!("{nova}/{region}/compute/v2.1")) },
            { "type": "network", "endpoints": everywhere(&|_| format!("{}/network", cloud.url)) },
            { "type": "identity", "endpoints": everywhere(&|_| format!("{}/identity/v3", cloud.url)) },
        ] } });
        (
            StatusCode::CREATED,
            [("x-subject-token", "a-token")],
            Json(catalog),
        )
    }

    fn instance(id: &str) -> Value {
        json!({
            "id": id, "name": format!("web {}", &id[..1]), "status": "ACTIVE",
            "tenant_id": if id == THIRD { RESEARCH } else { PAYMENTS },
            "OS-EXT-SRV-ATTR:host": HOST,
            "OS-EXT-SRV-ATTR:hypervisor_hostname": "compute-01.example.com",
        })
    }

    async fn server(State(cloud): State<Self>, Path((_, id)): Path<(String, String)>) -> Answer {
        if cloud.shows_one && [FIRST, SECOND, THIRD].contains(&id.as_str()) {
            return (
                StatusCode::OK,
                Json(json!({ "server": Self::instance(&id) })),
            );
        }
        let said = format!("Instance {id} could not be found.");
        (
            StatusCode::NOT_FOUND,
            Json(json!({ "itemNotFound": { "code": 404, "message": said } })),
        )
    }

    async fn servers() -> Json<Value> {
        let all: Vec<Value> = [FIRST, SECOND, THIRD].map(Self::instance).to_vec();
        Json(json!({ "servers": all }))
    }

    async fn project(Path(id): Path<String>) -> Json<Value> {
        let name = if id == PAYMENTS {
            "Payments"
        } else {
            "Research"
        };
        Json(json!({ "project": { "id": id, "name": name } }))
    }

    async fn network_agent(Path(id): Path<String>) -> Json<Value> {
        Json(json!({ "agent": { "id": id, "binary": "neutron-l3-agent", "host": HOST } }))
    }

    async fn services(State(cloud): State<Self>) -> Json<Value> {
        Json(json!({ "services": [{
            "id": "1", "binary": "nova-compute", "host": HOST, "status": "enabled",
            "state": cloud.host_state, "forced_down": false,
        }] }))
    }

    async fn enable(State(cloud): State<Self>, Path(region): Path<String>) -> Json<Value> {
        let what = "/os-services/enable".to_string();
        cloud.asked.lock().push((region, what));
        Json(json!({ "service": { "status": "enabled" } }))
    }

    async fn change(
        State(cloud): State<Self>,
        Path((region, id)): Path<(String, String)>,
    ) -> Answer {
        cloud.asked.lock().push((region, id.clone()));
        match cloud.of_second {
            Nova::Refuses(status, why) if id == SECOND => (
                StatusCode::from_u16(status).unwrap_or(StatusCode::IM_A_TEAPOT),
                Json(json!({ "conflictingRequest": { "code": status, "message": why } })),
            ),
            Nova::Hangs if id == SECOND => {
                tokio::time::sleep(Duration::from_secs(60)).await;
                (StatusCode::GATEWAY_TIMEOUT, Json(json!({})))
            }
            _ => (StatusCode::ACCEPTED, Json(json!({}))),
        }
    }

    /// What the agent answers to `command`, which has three seconds, where `protected` are its
    /// protected targets.
    async fn run(
        &self,
        command: &str,
        protected: &str,
    ) -> Result<ResourceCommandExecutionResult, Box<dyn std::error::Error>> {
        let env = EnvSource::from_pairs(vec![
            ("OPENSTACK_AUTH_URL", format!("{}/identity/v3", self.url)),
            ("OPENSTACK_CLOUD_NAME", "rig".to_string()),
            (
                "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_ID",
                "read-cred-id".to_string(),
            ),
            (
                "ONEUPTIME_AI_OPENSTACK_APPLICATION_CREDENTIAL_SECRET",
                "read-cred-secret".to_string(),
            ),
            ("ONEUPTIME_AI_ALLOW_WRITES", "true".to_string()),
            ("ONEUPTIME_AI_PROTECTED_TARGETS", protected.to_string()),
            (
                "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID",
                "write-cred-id".to_string(),
            ),
            (
                "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET",
                "write-cred-secret".to_string(),
            ),
        ]);
        let config = ResourceAiConfig::from_env(&env, Some(AiResourceType::OpenStackCloud));
        let argv = tokenize_resource_command(command)?;
        let policy = evaluate_openstack_argv(&argv);
        let guarded = GuardedCommand {
            resource_type: AiResourceType::OpenStackCloud,
            program: policy.program.clone(),
            args: policy.args.clone(),
            argv,
            tier: policy.tier,
            display_command: policy.display_command.clone(),
            policy,
            timeout_in_ms: 3_000,
        };
        Ok(execute_openstack_guarded_command(&config, &env, &guarded).await)
    }

    /// What the agent says `change` would touch, where `protected` are its protected targets.
    async fn dry_run(
        &self,
        change: &str,
        protected: &str,
    ) -> Result<OpenStackChangeReach, Box<dyn std::error::Error>> {
        let dry_run = change.replacen("openstack ", "openstack dry-run ", 1);
        let result = self.run(&dry_run, protected).await?;
        assert!(result.success, "{:?}", result.error);
        assert!(self.asked.lock().is_empty(), "a dry run changes nothing");
        let reach = read_openstack_change_reach(&result.stdout);
        Ok(reach.ok_or(result.stdout)?)
    }

    /// The changes it was asked for in `region`.
    fn asked(&self, region: &str) -> Vec<String> {
        let asked = self.asked.lock();
        asked
            .iter()
            .filter(|(of, _)| of == region)
            .map(|(_, what)| what.clone())
            .collect()
    }
}

fn evacuation() -> String {
    format!("openstack server evacuate {FIRST} {SECOND} {THIRD}")
}

/// What a change says it touched: how many instances of how many projects, and which.
fn touched(result: &ResourceCommandExecutionResult) -> Option<(usize, usize, Vec<String>)> {
    let reach: OpenStackChangeReach = read_openstack_change_reach(&result.stdout)?;
    let ids = reach.instances.into_iter().map(|instance| instance.id);
    Some((reach.instance_count, reach.project_count, ids.collect()))
}

/// What [`evacuation`] touches.
fn all_three() -> Option<(usize, usize, Vec<String>)> {
    Some((3, 2, [FIRST, SECOND, THIRD].map(str::to_string).to_vec()))
}

#[tokio::test]
async fn a_change_that_was_taken_says_what_it_touched_and_that_it_is_not_done_yet() -> TestResult {
    let cloud = Cloud::start(Nova::Accepts).await?;
    let result = cloud.run(&evacuation(), "").await?;
    assert!(result.success, "{:?}", result.error);
    assert_eq!(result.exit_code, 0);
    assert_eq!(cloud.asked("one"), [FIRST, SECOND, THIRD]);
    let said: Vec<&str> = result.stdout.lines().take(5).collect();
    assert_eq!(
        said,
        [
            "This changes 3 instances in 2 projects.".to_string(),
            format!("/servers/{FIRST}/action: Nova accepted it (HTTP 202)."),
            format!("/servers/{SECOND}/action: Nova accepted it (HTTP 202)."),
            format!("/servers/{THIRD}/action: Nova accepted it (HTTP 202)."),
            "The API took it, which is not the same as done: Nova works on an instance in the background, so read it again to see it took effect.".to_string(),
        ]
    );
    assert_eq!(touched(&result), all_three());
    Ok(())
}

#[tokio::test]
async fn an_evacuation_goes_on_past_an_instance_that_nova_will_not_take() -> TestResult {
    let locked = Nova::Refuses(409, "Cannot 'evacuate' instance while it is locked");
    let cloud = Cloud::start(locked).await?;
    let result = cloud.run(&evacuation(), "").await?;
    assert_eq!(cloud.asked("one"), [FIRST, SECOND, THIRD]);
    assert!(!result.success);
    assert_eq!(result.exit_code, 1);
    let why = format!("Nova answered POST /servers/{SECOND}/action with HTTP 409 (Cannot 'evacuate' instance while it is locked). Nova will not do this while the thing it names is in the state it is in: read it again before trying anything else.");
    let said: Vec<&str> = result.stdout.lines().skip(1).take(3).collect();
    assert_eq!(
        said,
        [
            format!("/servers/{FIRST}/action: Nova accepted it (HTTP 202)."),
            format!("/servers/{SECOND}/action: refused: {why}"),
            format!("/servers/{THIRD}/action: Nova accepted it (HTTP 202)."),
        ]
    );
    assert_eq!(result.error, Some(format!("Exit code 1: {why}")));
    // It failed part way, and still says what it was about.
    assert_eq!(touched(&result), all_three());
    Ok(())
}

#[tokio::test]
async fn an_evacuation_stops_where_the_credential_may_not_make_it() -> TestResult {
    let source = "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID";
    for (status, why) in [
        (401, format!("did not accept the token from {source}.")),
        (
            403,
            format!("The credential in {source} may not make this change."),
        ),
    ] {
        let cloud = Cloud::start(Nova::Refuses(status, "no")).await?;
        let result = cloud.run(&evacuation(), "").await?;
        // A 401 can be a token that has ended: one new login, one more try.
        let asked: &[&str] = match status {
            401 => &[FIRST, SECOND, SECOND],
            _ => &[FIRST, SECOND],
        };
        assert_eq!(cloud.asked("one"), asked, "{status}");
        assert_eq!((result.success, result.exit_code), (false, 1));
        let error = result.error.clone().unwrap_or_default();
        assert!(error.contains(&why), "{error}");
        assert_eq!(touched(&result), all_three());
    }
    Ok(())
}

#[tokio::test]
async fn an_evacuation_stops_where_nova_does_not_answer() -> TestResult {
    let cloud = Cloud::start(Nova::Hangs).await?;
    let result = cloud.run(&evacuation(), "").await?;
    // The second may have happened, and the third was not sent.
    assert_eq!(cloud.asked("one"), [FIRST, SECOND]);
    assert_eq!((result.success, result.exit_code), (false, 1));
    let line = format!("/servers/{SECOND}/action: no answer: Killed (timeout 3000ms): no answer for Nova's POST /servers/{SECOND}/action in time. The change may still be carried out: read the state of what it changes before sending it again.");
    assert!(result.stdout.contains(&line), "{}", result.stdout);
    assert_eq!(touched(&result), all_three());
    Ok(())
}

#[tokio::test]
async fn a_change_that_never_left_the_agent_reads_as_one_that_never_ran() -> TestResult {
    let cloud = Cloud::start(Nova::IsDown).await?;
    let result = cloud.run(&evacuation(), "").await?;
    assert_eq!(cloud.asked("one"), Vec::<String>::new());
    assert_eq!((result.success, result.exit_code), (false, -1));
    assert_eq!(result.stdout, "");
    assert!(result.error.is_some());
    // As does one that is refused on what it would touch.
    let cloud = Cloud::start(Nova::Accepts).await?;
    let result = cloud
        .run(&evacuation(), "project:d63a8b7c2f0c4d1e8a6b4f3e2d1c0b9a")
        .await?;
    assert_eq!(cloud.asked("one"), Vec::<String>::new());
    assert_eq!((result.exit_code, result.stdout.as_str()), (-1, ""));
    Ok(())
}

#[tokio::test]
async fn a_change_of_a_host_names_no_instance_it_did_not_read() -> TestResult {
    let cloud = Cloud::start(Nova::Accepts).await?;
    let result = cloud
        .run(
            &format!("openstack compute service set --enable {HOST} nova-compute"),
            "",
        )
        .await?;
    assert!(result.success, "{:?}", result.error);
    assert!(
        result.stdout.starts_with("This changes no instance.\n"),
        "{}",
        result.stdout
    );
    assert_eq!(touched(&result), Some((0, 0, Vec::new())));
    Ok(())
}

#[tokio::test]
async fn a_dry_run_says_what_the_agent_would_refuse() -> TestResult {
    let research = format!("project:{RESEARCH}");
    for (host_state, protected, why) in [
        ("down", "", None),
        ("down", research.as_str(), Some(research.as_str())),
        // Its host, as Nova names it and as its hypervisor does.
        ("down", "host:compute-01", Some("host:compute-01")),
        (
            "down",
            "host:compute-01.example.com",
            Some("host:compute-01.example.com"),
        ),
        ("up", "", Some("nova-compute on compute-01 reads up")),
    ] {
        let cloud = Cloud::start_with(Nova::Accepts, host_state, true).await?;
        let reach = cloud.dry_run(&evacuation(), protected).await?;
        assert!(reach.is_complete);
        assert_eq!((reach.instance_count, reach.project_count), (3, 2));
        assert_eq!(reach.projects[0].name.as_deref(), Some("Payments"));
        let refused = reach.would_be_refused.as_deref();
        assert_eq!(refused.is_some(), why.is_some(), "{protected} {refused:?}");
        if let (Some(refused), Some(why)) = (refused, why) {
            assert!(refused.contains(why), "{refused}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_instance_the_read_credential_is_not_shown_is_found_in_the_list() -> TestResult {
    let cloud = Cloud::start_with(Nova::Accepts, "down", false).await?;
    let reach = cloud.dry_run(&evacuation(), "").await?;
    assert_eq!(reach.problems, Vec::<String>::new());
    assert!(reach.is_complete);
    assert_eq!((reach.instance_count, reach.project_count), (3, 2));
    let result = cloud.run(&evacuation(), "").await?;
    assert!(result.success, "{:?}", result.error);
    Ok(())
}

#[tokio::test]
async fn an_instance_nobody_knows_is_named_as_one_it_could_not_read() -> TestResult {
    let unknown = "44444444-4444-4444-8444-444444444444";
    let change = format!("openstack server evacuate {FIRST} {unknown}");
    let cloud = Cloud::start(Nova::Accepts).await?;
    let reach = cloud.dry_run(&change, "").await?;
    assert!(!reach.is_complete);
    assert_eq!(reach.instance_count, 2);
    assert_eq!(reach.instances[1].id, unknown);
    assert_eq!(reach.instances[1].name, None);
    // The two others of its host stay where they are.
    assert_eq!(reach.left_behind_count, 2);
    assert_eq!(
        reach.problems,
        [format!("Nova answered GET /servers/{unknown} with HTTP 404 (Instance {unknown} could not be found.). This cloud has no such thing, or Nova here does not have this API.")]
    );
    let result = cloud.run(&change, "").await?;
    assert_eq!(cloud.asked("one"), Vec::<String>::new());
    let error = result.error.unwrap_or_default();
    assert!(
        error.contains("would touch, so it changed nothing. Nova answered GET"),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn a_dry_run_of_a_network_agent_says_what_its_host_holds() -> TestResult {
    let cloud = Cloud::start(Nova::Accepts).await?;
    let change = format!("openstack network agent set --disable {THIRD}");
    let reach = cloud.dry_run(&change, "").await?;
    assert_eq!(reach.kind, OpenStackReachKind::OnHost);
    assert_eq!((reach.instance_count, reach.project_count), (3, 2));
    let agent = reach.agent.unwrap_or_default();
    assert_eq!(agent.host.as_deref(), Some(HOST));
    assert_eq!(agent.binary.as_deref(), Some("neutron-l3-agent"));
    Ok(())
}

#[tokio::test]
async fn a_change_is_made_in_the_region_it_names() -> TestResult {
    let enable = format!("openstack compute service set --enable {HOST} nova-compute");
    let cloud = Cloud::start(Nova::Accepts).await?;
    let result = cloud
        .run(&format!("{enable} --os-region-name two"), "")
        .await?;
    assert!(result.success, "{:?}", result.error);
    assert_eq!(cloud.asked("two"), ["/os-services/enable"]);
    assert_eq!(cloud.asked("one"), Vec::<String>::new());

    // With none it is the first, for every service.
    cloud.run(&enable, "").await?;
    assert_eq!(cloud.asked("one"), ["/os-services/enable"]);

    let nowhere = cloud
        .run(&format!("{enable} --os-region-name three"), "")
        .await?;
    assert_eq!(nowhere.exit_code, -1);
    let error = nowhere.error.unwrap_or_default();
    assert!(
        error.contains("Regions in the catalog: one, two."),
        "{error}"
    );
    assert_eq!(cloud.asked.lock().len(), 2);
    Ok(())
}
