//! Which probe something is set up with, and what every member reads of a monitor status (#22213):
//! asked through the API as the Dashboard asks it, by people and by API keys that hold one
//! product's role, or whose team blocks one. What is offered to them can be saved.

use crate::api::{id_of, message_of, ok, Api, Res};
use axum::http::{Method, StatusCode};
use ou_db_pg::{PermissionScope, UserPermission};
use ou_domain_core::hooks::{register_model_hooks_with_deps, CoreHookDeps};
use ou_domain_core::infra_hooks::register_infra_hooks;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

const PROBES_TO_PICK: &str = "/api/probe/probes-to-pick";
const PROBES: &str = "/api/probe/get-list";
const STATUSES: &str = "/api/monitor-status/get-list";

/// A project with the probes Berlin, labelled Production, and Munich, labelled Staging, and with
/// two monitor statuses. Another project has one of each, and there is a global probe.
struct Project {
    api: Api,
    berlin: Uuid,
    munich: Uuid,
    elsewhere: Uuid,
    production: String,
    staging: String,
}

impl Project {
    async fn start() -> Res<Option<Self>> {
        let api = Api::start(|hooks| {
            register_infra_hooks(hooks, None)?;
            register_model_hooks_with_deps(hooks, CoreHookDeps::default())
        })
        .await?;
        let Some(api) = api.map(Api::with_domain_routes) else {
            return Ok(None);
        };
        let other = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'Other', 'other')"#,
        )
        .bind(other)
        .execute(&api.pool)
        .await?;

        let mut probes = Vec::new();
        for (name, project, status) in [
            ("Munich", Some(api.project), "disconnected"),
            ("Berlin", Some(api.project), "connected"),
            ("Elsewhere", Some(other), "connected"),
            ("Shared", None, "connected"),
        ] {
            let probe: Uuid = sqlx::query_scalar(
                r#"INSERT INTO "Probe" ("_id", version, "projectId", "isGlobalProbe", name, slug, key,
                       "egressIpAddress", "connectionStatus", "probeVersion")
                   VALUES (gen_random_uuid(), 1, $1, $1 IS NULL, $2, $2, 'key of ' || $2,
                       '203.0.113.7', $3, '19.1.0')
                   RETURNING "_id""#,
            )
            .bind(project)
            .bind(name)
            .bind(status)
            .fetch_one(&api.pool)
            .await?;
            probes.push(probe);
        }
        let mut labels = Vec::new();
        for (name, probe) in [("Production", probes[1]), ("Staging", probes[0])] {
            let label: Uuid = sqlx::query_scalar(
                r#"INSERT INTO "Label" ("_id", version, "projectId", name, slug, color)
                   VALUES (gen_random_uuid(), 1, $1, $2, $2, '#16a34a') RETURNING "_id""#,
            )
            .bind(api.project)
            .bind(name)
            .fetch_one(&api.pool)
            .await?;
            sqlx::query(r#"INSERT INTO "ProbeLabel" ("probeId", "labelId") VALUES ($1, $2)"#)
                .bind(probe)
                .bind(label)
                .execute(&api.pool)
                .await?;
            labels.push(label.to_string());
        }
        for (name, project, priority) in [
            ("Operational", api.project, 1),
            ("Offline", api.project, 2),
            ("Elsewhere", other, 1),
        ] {
            sqlx::query(
                r#"INSERT INTO "MonitorStatus" ("_id", version, "projectId", name, slug, color,
                       priority, "isOperationalState", "isOfflineState")
                   VALUES (gen_random_uuid(), 1, $1, $2, $2, '#2ab57d', $3, $3 = 1, $3 = 2)"#,
            )
            .bind(project)
            .bind(name)
            .bind(priority)
            .execute(&api.pool)
            .await?;
        }
        Ok(Some(Self {
            api,
            berlin: probes[1],
            munich: probes[0],
            elsewhere: probes[2],
            production: labels[0].clone(),
            staging: labels[1].clone(),
        }))
    }

    /// What the project's probes are to who may pick any of them: by name, and nothing else of
    /// them but whether each is connected.
    fn both(&self) -> Value {
        json!({
            "data": [
                { "_id": self.berlin, "name": "Berlin", "connectionStatus": "connected" },
                { "_id": self.munich, "name": "Munich", "connectionStatus": "disconnected" },
            ],
            "count": 2, "skip": 0, "limit": 2,
        })
    }

    /// The probes offered to the person of `session`.
    async fn offered_in(&self, session: &str) -> Res<Value> {
        let asked = self.api.ask_as(session, Method::POST, PROBES_TO_PICK, None);
        Ok(ok(asked.await?))
    }

    /// The probes offered to somebody who holds `permissions`.
    async fn offered_to(&self, permissions: Vec<UserPermission>) -> Res<Value> {
        self.offered_in(&self.api.sign_in(permissions).await?).await
    }

    /// The probes offered to an API key that holds `permission`.
    async fn offered_to_a_key(&self, permission: &str) -> Res<Value> {
        let key = self.api.api_key(&[permission]);
        let asked = self.api.post_with_api_key(key, PROBES_TO_PICK, json!({}));
        Ok(ok(asked.await?))
    }
}

/// The names of the records of a list, in its order.
fn names(list: &Value) -> String {
    let records = list["data"].as_array().into_iter().flatten();
    let names: Vec<&str> = records.filter_map(|it| it["name"].as_str()).collect();
    names.join(" ")
}

fn may(permission: &str) -> UserPermission {
    UserPermission::allow(permission)
}

/// What a list is asked for: these columns, in this order.
fn list_of(columns: &[&str], sort: &str) -> Value {
    let select = columns.iter().map(|column| (*column, json!(true)));
    json!({
        "select": select.collect::<std::collections::HashMap<_, _>>(),
        "sort": { sort: "ASC" },
        "query": {},
    })
}

/// Each role that sees something a probe works for is told what the project's probes are called:
/// who sets it up picks one for it, and who only looks filters a list by it. Nobody else is.
#[tokio::test]
async fn whoever_sees_what_a_probe_works_for_picks_one_by_its_name() -> Res<()> {
    let project = or_skip!(Project::start().await?);
    let nothing = json!({ "data": [], "count": 0, "skip": 0, "limit": 0 });
    for (role, offered) in [
        ("DataObservabilityAdmin", &project.both()),
        ("HostMember", &project.both()),
        ("NetworkAdmin", &project.both()),
        ("NetworkMember", &project.both()),
        ("NetworkViewer", &project.both()),
        ("OpenStackMember", &project.both()),
        ("ProjectMember", &project.both()),
        ("SecurityMember", &project.both()),
        ("StorageArrayMember", &project.both()),
        ("VMwareMember", &project.both()),
        ("VMwareViewer", &project.both()),
        ("XcpNgMember", &project.both()),
        ("AlertAdmin", &nothing),
        ("DataObservabilityViewer", &nothing),
        ("RumAdmin", &nothing),
    ] {
        let to_a_person = project.offered_to(vec![may(role)]).await?;
        assert_eq!(&to_a_person, offered, "{role}");
        // A key sees and sets up what a person with its permissions does.
        let to_a_key = project.offered_to_a_key(role).await?;
        assert_eq!(&to_a_key, offered, "a key: {role}");
    }
    assert_eq!(project.offered_to(Vec::new()).await?, nothing);
    Ok(())
}

/// The labels of the permission that lets somebody in say which probes they pick from, and a
/// block takes away what it says and nothing else.
#[tokio::test]
async fn the_probes_offered_are_the_ones_a_permission_reaches() -> Res<()> {
    let project = or_skip!(Project::start().await?);
    let (production, staging) = ([&project.production], [&project.staging]);
    let vmware = || may("VMwareMember");
    let block = UserPermission::block;
    for (what, permissions, offered) in [
        (
            "limited to a label",
            vec![vmware().with_labels(production)],
            "Berlin",
        ),
        (
            "limited to what they own, which every probe can be picked for",
            vec![vmware().with_scope(PermissionScope::Owned)],
            "Berlin Munich",
        ),
        (
            "limited to a label in one product, and not in another",
            vec![vmware().with_labels(production), may("NetworkMember")],
            "Berlin Munich",
        ),
        (
            "with a block on reading the probes of a label",
            vec![vmware(), block("ReadProjectProbe").with_labels(staging)],
            "Berlin",
        ),
        (
            "with a block on reading probes",
            vec![vmware(), block("ReadProjectProbe")],
            "",
        ),
        (
            "with a block on the role itself",
            vec![vmware(), block("VMwareMember")],
            "",
        ),
        (
            "with a block on one of two products",
            vec![vmware(), may("NetworkMember"), block("VMwareMember")],
            "Berlin Munich",
        ),
        (
            "with a role for the whole project and a block on a product",
            vec![may("ProjectMember"), block("NetworkMember")],
            "Berlin Munich",
        ),
    ] {
        let to_them = project.offered_to(permissions).await?;
        assert_eq!(names(&to_them), offered, "{what}");
    }
    Ok(())
}

/// What a VMware Member picks is what they save: the vCenter keeps the probe. A probe of another
/// project, which nobody offers, is refused.
#[tokio::test]
async fn a_picked_probe_is_saved_with_the_vcenter_it_collects() -> Res<()> {
    let project = or_skip!(Project::start().await?);
    let api = &project.api;
    let person = api.sign_in(vec![may("VMwareMember")]).await?;
    let with_probe = |probe: &Value| {
        json!({ "data": {
            "collectionMethod": "Probe",
            "vcenterUrl": "vcsa.example.com",
            "vcenterUsername": "oneuptime@vsphere.local",
            "vcenterPassword": "secret",
            "collectionProbeId": probe,
        } })
    };
    let save = |probe: &Value| {
        api.ask_as(
            &person,
            Method::POST,
            "/api/vmware-vcenter",
            Some(with_probe(probe)),
        )
    };

    let offered = project.offered_in(&person).await?;
    let picked = &offered["data"][1]["_id"];
    assert_eq!(picked, &json!(project.munich));
    let saved = ok(save(picked).await?);
    let saved = api.saved("VMwareVCenter", &id_of(&saved)).await?;
    assert_eq!(&saved["collectionProbeId"], picked);

    let (status, refusal) = save(&json!(project.elsewhere)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
    Ok(())
}

/// A team that keeps Network from its people keeps nothing else from them: a Project Member still
/// reads the statuses and the probes a monitor is set up with, and sets one up.
#[tokio::test]
async fn a_project_member_whose_team_blocks_network_sets_up_a_monitor() -> Res<()> {
    let project = or_skip!(Project::start().await?);
    let api = &project.api;
    for role in ["NetworkViewer", "NetworkMember", "NetworkAdmin"] {
        let person = api
            .sign_in(vec![may("ProjectMember"), UserPermission::block(role)])
            .await?;
        let list = |uri: &'static str, columns: &[&str], sort: &str| {
            api.ask_as(&person, Method::POST, uri, Some(list_of(columns, sort)))
        };
        let (status, refusal) = list("/api/network-device/get-list", &["name"], "name").await?;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{role}: {refusal}"
        );

        let columns = ["name", "color", "isOperationalState", "isOfflineState"];
        let statuses = ok(list(STATUSES, &columns, "priority").await?);
        assert_eq!(names(&statuses), "Operational Offline", "{role}");
        assert_eq!(statuses["data"][0]["isOperationalState"], json!(true));
        let columns = ["name", "shouldAutoEnableProbeOnNewMonitors"];
        let probes = ok(list(PROBES, &columns, "name").await?);
        assert_eq!(names(&probes), "Berlin Munich", "{role}");

        let monitor = json!({
            "data": { "name": "Front door", "monitorType": "Ping", "monitorSteps": ping() },
            "miscDataProps": { "probes": [project.berlin] },
        });
        let created = api.ask_as(&person, Method::POST, "/api/monitor", Some(monitor));
        let created = Uuid::parse_str(&id_of(&ok(created.await?)))?;
        let works_with: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "probeId" FROM "MonitorProbe" WHERE "monitorId" = $1 AND "isEnabled""#,
        )
        .bind(created)
        .fetch_all(&api.pool)
        .await?;
        assert_eq!(works_with, [project.berlin], "{role}");
    }
    Ok(())
}

/// The steps of a monitor that pings one address.
fn ping() -> Value {
    json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
        { "_type": "MonitorStep", "value": {
            "id": Uuid::new_v4(),
            "monitorDestination": { "_type": "Hostname", "value": "10.0.0.5" },
            "monitorCriteria": {
                "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] },
            },
        } },
    ] } })
}

/// Every member of a project reads what its statuses are called, their color and their order, as
/// they read its labels - and not what they count as, nor another project's. A team that blocks
/// reading the statuses is still obeyed, and an API key is no member.
#[tokio::test]
async fn every_member_reads_what_a_status_is_called() -> Res<()> {
    let project = or_skip!(Project::start().await?);
    let api = &project.api;
    let shown = list_of(&["name", "color", "priority"], "priority");
    let counted_as = list_of(&["name", "isOperationalState"], "priority");
    let ask = |person: String, list: &Value| {
        let list = Some(list.clone());
        async move { api.ask_as(&person, Method::POST, STATUSES, list).await }
    };
    for permissions in [
        Vec::new(),
        vec![may("NetworkViewer")],
        vec![may("VMwareMember"), UserPermission::block("NetworkViewer")],
    ] {
        let what = format!("{permissions:?}");
        let person = api.sign_in(permissions).await?;
        let statuses = ok(ask(person.clone(), &shown).await?);
        assert_eq!(names(&statuses), "Operational Offline", "{what}");
        assert_eq!(
            statuses["data"][1]["color"],
            json!({ "_type": "Color", "value": "#2ab57d" })
        );
        assert_eq!(statuses["data"][1]["priority"], json!(2), "{what}");
        let (status, refusal) = ask(person, &counted_as).await?;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{what}: {refusal}"
        );
    }

    // Whom a team keeps from the statuses reads none of them.
    let blocks = UserPermission::block("ReadProjectMonitorStatus");
    let person = api.sign_in(vec![may("NetworkViewer"), blocks]).await?;
    let (status, refusal) = ask(person, &shown).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refusal}");
    assert!(
        message_of(&refusal).contains("Read Monitor Status is in your team's"),
        "{refusal}"
    );

    let key = api.api_key(&["NetworkMember"]);
    let (status, refusal) = api.post_with_api_key(key, STATUSES, shown.clone()).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refusal}");
    let key = api.api_key(&["ReadProjectMonitorStatus"]);
    let statuses = ok(api.post_with_api_key(key, STATUSES, shown).await?);
    assert_eq!(names(&statuses), "Operational Offline");
    Ok(())
}
