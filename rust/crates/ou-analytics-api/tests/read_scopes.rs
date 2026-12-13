//! Read scopes worked out as Node's `ModelPermission.getReadScope` works them
//! out. `fixtures/node_read_scopes.json` holds Node's answers for the rows
//! below, with its lookups stubbed to name what they were asked for; the store
//! here names resources the same way, so the two answers can be compared.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use ou_analytics_api::read_scope::{
    restricted_ai_services, AiConnection, ReadScopes, ResourceScopeStore, COMPANY_TOOL_PROVIDERS,
};
use ou_analytics_api::scope::{authorize_and_scope_query, CallerContext, OperationKind};
use ou_analytics_api::AnalyticsApiError;
use ou_db_pg::{OwnerTableEntry, PermissionScope, UserPermission};
use ou_schema_ir::{find_ch_table, ChTableDescriptor};
use parking_lot::Mutex;
use serde_json::{Map, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const P: &str = "11111111-1111-1111-1111-111111111111";
const P2: &str = "33333333-3333-3333-3333-333333333333";
const P3: &str = "44444444-4444-4444-4444-444444444444";
const U: &str = "22222222-2222-2222-2222-222222222222";
const L1: &str = "aaaaaaaa-0000-0000-0000-000000000001";
const L2: &str = "aaaaaaaa-0000-0000-0000-000000000002";
const T1: &str = "bbbbbbbb-0000-0000-0000-000000000001";
const T2: &str = "bbbbbbbb-0000-0000-0000-000000000002";

/// `text` with each ID the fixture shortens shortened.
fn short(text: &str) -> String {
    [
        (P, "P"),
        (P2, "P2"),
        (P3, "P3"),
        (U, "U"),
        (L1, "L1"),
        (L2, "L2"),
        (T1, "T1"),
        (T2, "T2"),
    ]
    .iter()
    .fold(text.to_string(), |text, (id, name)| text.replace(id, name))
}

/// `ids` as Node's stub names a filter on them: lowercased, sorted, joined.
fn joined(ids: &[String]) -> String {
    let mut ids: Vec<String> = ids.iter().map(|id| id.to_lowercase()).collect();
    ids.sort();
    ids.join("+")
}

/// Names each resource for the lookup that found it, as Node's stub does.
#[derive(Default)]
struct NamingStore {
    lookups: Mutex<Vec<String>>,
}

impl NamingStore {
    fn lookups(&self) -> Vec<String> {
        self.lookups.lock().clone()
    }
}

#[async_trait]
impl ResourceScopeStore for NamingStore {
    async fn owned_ids(
        &self,
        owner: &OwnerTableEntry,
        project_id: &str,
        user_id: Option<&str>,
        team_ids: &[String],
    ) -> Result<Vec<String>, String> {
        self.lookups
            .lock()
            .push(format!("owned {}", owner.table_name));
        let mut ids = Vec::new();
        if let Some(user) = user_id {
            ids.push(format!(
                "{}|user={}|{}",
                owner.owner_user_table.to_lowercase(),
                user,
                project_id
            ));
        }
        if !team_ids.is_empty() {
            ids.push(format!(
                "{}|teams={}|{}",
                owner.owner_team_table.to_lowercase(),
                joined(team_ids),
                project_id
            ));
        }
        Ok(ids)
    }

    async fn labelled_ids(
        &self,
        kind: &OwnerTableEntry,
        project_id: &str,
        label_ids: &[String],
    ) -> Result<Vec<String>, String> {
        self.lookups
            .lock()
            .push(format!("labelled {}", kind.table_name));
        Ok(vec![format!(
            "{}|labels={}|{}",
            kind.table_name.to_lowercase(),
            joined(label_ids),
            project_id
        )])
    }

    async fn ai_connections(&self, project_id: &str) -> Result<Vec<AiConnection>, String> {
        self.lookups
            .lock()
            .push(format!("ai {}", short(project_id)));
        Ok(vec![AiConnection {
            service_id: format!("AI-SVC-{}", &project_id[..4]),
            provider: "claude-enterprise".to_string(),
            conversation_readers: "admins".to_string(),
        }])
    }
}

/// A permission row, as the Node script writes them.
#[derive(Default, Clone, Copy)]
struct Row {
    labels: &'static [&'static str],
    block: bool,
    scope: Option<PermissionScope>,
    team: Option<(&'static str, &'static str)>,
}

fn row(permission: &str, opts: Row) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: opts.labels.iter().map(ToString::to_string).collect(),
        is_block_permission: opts.block,
        scope: opts.scope,
        team_id: opts.team.map(|(id, _)| id.to_string()),
        team_name: opts.team.map(|(_, name)| name.to_string()),
    }
}

fn allow(permission: &str) -> UserPermission {
    row(permission, Row::default())
}

fn labelled(permission: &str, labels: &'static [&'static str]) -> UserPermission {
    row(
        permission,
        Row {
            labels,
            ..Row::default()
        },
    )
}

fn owned(permission: &str, team: Option<&'static str>) -> UserPermission {
    row(
        permission,
        Row {
            scope: Some(PermissionScope::Owned),
            team: team.map(|id| (id, "")),
            ..Row::default()
        },
    )
}

fn block(permission: &str, labels: &'static [&'static str]) -> UserPermission {
    row(
        permission,
        Row {
            labels,
            block: true,
            ..Row::default()
        },
    )
}

fn table(name: &str) -> Result<&'static ChTableDescriptor, String> {
    find_ch_table(name).ok_or(format!("{name} is a table"))
}

/// A member of `P` holding `rows`.
fn member(rows: Vec<UserPermission>) -> CallerContext {
    CallerContext {
        tenant_id: Some(P.to_string()),
        user_id: Some(U.to_string()),
        permission_rows: BTreeMap::from([(P.to_string(), rows)]),
        ..CallerContext::default()
    }
}

/// A member of each project of `rows`, reading across them.
fn member_across(rows: Vec<(&str, Vec<UserPermission>)>) -> CallerContext {
    CallerContext {
        user_id: Some(U.to_string()),
        is_multi_tenant_query: true,
        allowed_project_ids: rows.iter().map(|(p, _)| p.to_string()).collect(),
        permission_rows: rows
            .into_iter()
            .map(|(p, rows)| (p.to_string(), rows))
            .collect(),
        ..CallerContext::default()
    }
}

fn shortened(ids: &[String]) -> Vec<String> {
    let mut ids: Vec<String> = ids.iter().map(|id| short(id)).collect();
    ids.sort();
    ids
}

/// Node's answer for `scenario`: the IDs read (`None`: every resource) and
/// the IDs blocked.
type Scope = (Option<Vec<String>>, Vec<String>);

fn node_scope(fixture: &Value, scenario: &str) -> Result<Scope, String> {
    let scope = &fixture["scopes"][scenario];
    let ids = |value: &Value| -> Result<Vec<String>, String> {
        value
            .as_array()
            .ok_or(format!("{scenario}: a list"))?
            .iter()
            .map(|id| {
                id.as_str()
                    .map(ToString::to_string)
                    .ok_or("an id".to_string())
            })
            .collect()
    };
    let readable = match &scope["readable"] {
        Value::Null => None,
        list => Some(ids(list)?),
    };
    Ok((readable, ids(&scope["blocked"])?))
}

fn fixture() -> Result<Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str(include_str!(
        "fixtures/node_read_scopes.json"
    ))?)
}

/// The rows of each scenario Node answers, with the table and operation read.
fn scenarios() -> Vec<(
    &'static str,
    &'static str,
    Vec<UserPermission>,
    OperationKind,
)> {
    use OperationKind::{Create, Delete, Read, Update};
    vec![
        ("member", "LogItemV3", vec![allow("ProjectMember")], Read),
        (
            "labels",
            "LogItemV3",
            vec![labelled("ReadTelemetryServiceLog", &[L2, L1])],
            Read,
        ),
        (
            "owned-team",
            "LogItemV3",
            vec![owned("ReadTelemetryServiceLog", Some(T1))],
            Read,
        ),
        (
            "owned-and-labels",
            "LogItemV3",
            vec![
                owned("TelemetryViewer", None),
                labelled("ReadTelemetryServiceLog", &[L1]),
            ],
            Read,
        ),
        (
            "member-label-block",
            "LogItemV3",
            vec![
                allow("ProjectMember"),
                block("ReadTelemetryServiceLog", &[L2]),
            ],
            Read,
        ),
        (
            "labels-less-block",
            "LogItemV3",
            vec![
                labelled("ReadTelemetryServiceLog", &[L1]),
                block("ProjectMember", &[L2]),
            ],
            Read,
        ),
        (
            "wildcard",
            "LogItemV3",
            vec![allow("ReadAllOperationalResources")],
            Read,
        ),
        (
            "wildcard-labels",
            "LogItemV3",
            vec![labelled("ReadAllOperationalResources", &[L1])],
            Read,
        ),
        (
            "member-wildcard-label-block",
            "LogItemV3",
            vec![
                allow("ProjectMember"),
                block("ReadAllOperationalResources", &[L2]),
            ],
            Read,
        ),
        (
            "wildcard-wildcard-label-block",
            "LogItemV3",
            vec![
                allow("ReadAllOperationalResources"),
                block("ReadAllOperationalResources", &[L2]),
            ],
            Read,
        ),
        (
            "owner-owned",
            "LogItemV3",
            vec![owned("ProjectOwner", None)],
            Read,
        ),
        (
            "owned-two-teams",
            "LogItemV3",
            vec![
                owned("TelemetryViewer", Some(T2)),
                owned("ReadTelemetryServiceLog", Some(T1)),
                owned("ProjectMember", Some(T1)),
            ],
            Read,
        ),
        (
            "all-scope-labels",
            "LogItemV3",
            vec![row(
                "ReadTelemetryServiceLog",
                Row {
                    labels: &[L1],
                    scope: Some(PermissionScope::All),
                    ..Row::default()
                },
            )],
            Read,
        ),
        (
            "labels-scope",
            "LogItemV3",
            vec![row(
                "ReadTelemetryServiceLog",
                Row {
                    labels: &[L1],
                    scope: Some(PermissionScope::Labels),
                    ..Row::default()
                },
            )],
            Read,
        ),
        (
            "monitor-log-labels",
            "MonitorLogV4",
            vec![labelled("ReadProjectMonitor", &[L1])],
            Read,
        ),
        (
            "monitor-log-owned",
            "MonitorLogV4",
            vec![owned("MonitorViewer", Some(T1))],
            Read,
        ),
        (
            "monitor-log-member-block",
            "MonitorLogV4",
            vec![allow("ProjectMember"), block("MonitorViewer", &[L2])],
            Read,
        ),
        (
            "span-member",
            "SpanItemV3",
            vec![allow("ProjectMember")],
            Read,
        ),
        (
            "span-admin",
            "SpanItemV3",
            vec![allow("ProjectAdmin")],
            Read,
        ),
        (
            "span-labels",
            "SpanItemV3",
            vec![labelled("ReadTelemetryServiceTraces", &[L1])],
            Read,
        ),
        (
            "span-owner-with-labels",
            "SpanItemV3",
            vec![labelled("ProjectOwner", &[L1])],
            Read,
        ),
        (
            "log-update-labels",
            "LogItemV3",
            vec![
                allow("ProjectMember"),
                labelled("EditTelemetryServiceLog", &[L1]),
            ],
            Update,
        ),
        (
            "log-delete-member",
            "LogItemV3",
            vec![allow("ProjectMember")],
            Delete,
        ),
        (
            "log-create-labels",
            "LogItemV3",
            vec![
                allow("TelemetryViewer"),
                labelled("CreateTelemetryServiceLog", &[L1]),
            ],
            Create,
        ),
        (
            "log-create-owned-block",
            "LogItemV3",
            vec![
                allow("TelemetryViewer"),
                owned("CreateTelemetryServiceLog", None),
                block("ProjectMember", &[L2]),
            ],
            Create,
        ),
    ]
}

#[tokio::test]
async fn each_scope_is_the_one_node_works_out() -> TestResult {
    let fixture = fixture()?;
    for (scenario, table_name, rows, op) in scenarios() {
        let scopes = ReadScopes::new(Arc::new(NamingStore::default()));
        let caller = scopes
            .scope_to_table(member(rows), table(table_name)?, op)
            .await?;
        let (readable, blocked) = node_scope(&fixture, scenario)?;
        // A write's own scope is the one Node answers for its operation.
        let ours = if op.is_write() {
            caller.writable_resource_ids
        } else {
            caller.readable_resource_ids
        };
        assert_eq!(
            ours.as_deref().map(shortened),
            readable,
            "{scenario}: the resources read"
        );
        assert_eq!(
            shortened(&caller.blocked_resource_ids),
            blocked,
            "{scenario}: the resources blocked"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_caller_the_table_refuses_is_refused_with_nothing_looked_up() -> TestResult {
    let fixture = fixture()?;
    let refused = [
        // Node refuses it in the table check before its scope is worked out.
        (
            "table-block",
            vec![
                allow("ProjectMember"),
                row(
                    "ReadTelemetryServiceLog",
                    Row {
                        block: true,
                        team: Some((T1, "Night Shift")),
                        ..Row::default()
                    },
                ),
            ],
        ),
        ("unrelated", vec![allow("ReadIncident")]),
        (
            "wildcard-blocked",
            vec![
                allow("ReadAllOperationalResources"),
                block("ReadAllOperationalResources", &[]),
            ],
        ),
    ];
    assert!(fixture["scopes"]["table-block"]["error"]
        .as_str()
        .is_some_and(|e| e.contains("Night Shift")));
    for (scenario, rows) in refused {
        let store = Arc::new(NamingStore::default());
        let scopes = ReadScopes::new(Arc::clone(&store) as Arc<dyn ResourceScopeStore>);
        let held = CallerContext {
            permissions: rows
                .iter()
                .filter(|r| !r.is_block_permission)
                .map(|r| r.permission.clone())
                .collect(),
            blocked_permissions: rows
                .iter()
                .filter(|r| r.is_block_permission && r.label_ids.is_empty())
                .map(|r| r.permission.clone())
                .collect(),
            ..member(rows)
        };
        let log = table("LogItemV3")?;
        let caller = scopes
            .scope_to_table(held, log, OperationKind::Read)
            .await?;
        assert!(store.lookups().is_empty(), "{scenario}");
        assert_eq!(caller.readable_resource_ids, None, "{scenario}");
        let refusal =
            authorize_and_scope_query(&caller, log, OperationKind::Read, &mut Map::new(), &[]);
        assert!(refusal.is_err(), "{scenario}");
    }
    Ok(())
}

#[tokio::test]
async fn a_caller_with_a_grant_over_the_project_looks_nothing_up() -> TestResult {
    let store = Arc::new(NamingStore::default());
    let scopes = ReadScopes::new(Arc::clone(&store) as Arc<dyn ResourceScopeStore>);
    assert_eq!(format!("{scopes:?}"), "ReadScopes { .. }");
    let caller = scopes
        .scope_to_table(
            member(vec![allow("ProjectMember")]),
            table("LogItemV3")?,
            OperationKind::Read,
        )
        .await?;
    assert_eq!(caller.readable_resource_ids, None);
    assert!(store.lookups().is_empty());

    // Nor do root, a master admin, a request naming no project, or a table
    // whose rows name no resource.
    let audit = table("AuditLogV2")?;
    for caller in [
        CallerContext::root(P),
        CallerContext {
            is_master_admin: true,
            ..member(vec![labelled("ProjectMember", &[L1])])
        },
        CallerContext {
            tenant_id: None,
            ..member(vec![labelled("ProjectMember", &[L1])])
        },
    ] {
        let scoped = scopes
            .scope_to_table(caller, table("LogItemV3")?, OperationKind::Read)
            .await?;
        assert_eq!(scoped.readable_resource_ids, None);
    }
    let scoped = scopes
        .scope_to_table(
            member(vec![labelled("ProjectOwner", &[L1])]),
            audit,
            OperationKind::Read,
        )
        .await?;
    assert_eq!(scoped.readable_resource_ids, None);
    assert!(store.lookups().is_empty());
    Ok(())
}

#[tokio::test]
async fn the_ai_services_of_a_project_are_looked_up_once_in_a_while() -> TestResult {
    let store = Arc::new(NamingStore::default());
    let scopes = ReadScopes::new(Arc::clone(&store) as Arc<dyn ResourceScopeStore>);
    let spans = table("SpanItemV3")?;
    for _ in 0..3 {
        let caller = scopes
            .scope_to_table(
                member(vec![allow("ProjectMember")]),
                spans,
                OperationKind::Read,
            )
            .await?;
        assert_eq!(caller.blocked_resource_ids, vec!["ai-svc-1111".to_string()]);
    }
    assert_eq!(store.lookups(), vec!["ai P".to_string()]);

    // An owner holding ProjectOwner for some labels only reads them all.
    let caller = scopes
        .scope_to_table(
            member(vec![labelled("ProjectOwner", &[L1])]),
            spans,
            OperationKind::Read,
        )
        .await?;
    assert!(caller.blocked_resource_ids.is_empty());
    Ok(())
}

#[test]
fn company_tool_services_are_restricted_unless_everyone_reads_them() -> TestResult {
    let fixture = fixture()?;
    let providers: Vec<String> = serde_json::from_value(fixture["companyToolProviders"].clone())?;
    assert_eq!(providers, COMPANY_TOOL_PROVIDERS.to_vec());
    let connection = |service: &str, provider: &str, readers: &str| AiConnection {
        service_id: service.to_string(),
        provider: provider.to_string(),
        conversation_readers: readers.to_string(),
    };
    // The rows the Node script asks about; a null is no text here.
    let rows = [
        connection("SVC-B", &providers[0], "admins"),
        connection("svc-a", &providers[1], ""),
        connection("svc-c", &providers[0], "everyone"),
        connection("svc-d", "OpenAI", "admins"),
        connection("svc-e", "", ""),
        connection("", &providers[0], ""),
        connection("SVC-B", &providers[1], "Everyone"),
    ];
    let node: Vec<String> = serde_json::from_value(fixture["restrictedOfRows"].clone())?;
    assert_eq!(restricted_ai_services(&rows), node);
    Ok(())
}

#[tokio::test]
async fn a_request_across_projects_reads_each_project_in_its_own_scope() -> TestResult {
    let log = table("LogItemV3")?;
    let scopes = ReadScopes::new(Arc::new(NamingStore::default()));

    // Narrowed in two projects, and nothing in a third: the third is left out.
    let caller = scopes
        .scope_to_table(
            member_across(vec![
                (P, vec![labelled("ReadTelemetryServiceLog", &[L1])]),
                (P2, vec![labelled("ReadTelemetryServiceLog", &[L2])]),
                (P3, vec![allow("ReadIncident")]),
            ]),
            log,
            OperationKind::Read,
        )
        .await?;
    assert_eq!(caller.allowed_project_ids, vec![P, P2]);
    let readable = shortened(&caller.readable_resource_ids.clone().unwrap_or_default());
    assert_eq!(readable.len(), 38);
    assert!(readable.contains(&"service|labels=L1|P".to_string()));
    assert!(readable.contains(&"service|labels=L2|P2".to_string()));
    let mut query = Map::new();
    authorize_and_scope_query(&caller, log, OperationKind::Read, &mut query, &[])?;
    assert_eq!(query["projectId"]["value"], serde_json::json!([P, P2]));

    // Read whole in one project, blocked from the table in another.
    let caller = scopes
        .scope_to_table(
            member_across(vec![
                (P, vec![allow("ProjectMember")]),
                (
                    P2,
                    vec![
                        allow("ProjectMember"),
                        block("ReadTelemetryServiceLog", &[]),
                    ],
                ),
            ]),
            log,
            OperationKind::Read,
        )
        .await?;
    assert_eq!(caller.allowed_project_ids, vec![P]);
    assert_eq!(caller.readable_resource_ids, None);
    assert!(caller.blocked_permissions.is_empty());

    // Read whole in one project and narrowed in another: one list of
    // resources cannot read the first whole, so it reads the second's alone.
    let caller = scopes
        .scope_to_table(
            member_across(vec![
                (P, vec![allow("ProjectMember")]),
                (P2, vec![labelled("ReadTelemetryServiceLog", &[L1])]),
            ]),
            log,
            OperationKind::Read,
        )
        .await?;
    assert_eq!(caller.allowed_project_ids, vec![P, P2]);
    let readable = shortened(&caller.readable_resource_ids.unwrap_or_default());
    assert_eq!(readable.len(), 19);
    assert!(readable.iter().all(|id| id.ends_with("|P2")));

    // A project's restricted AI services stay out of a span read across projects.
    let caller = scopes
        .scope_to_table(
            member_across(vec![
                (P, vec![allow("ProjectMember")]),
                (P2, vec![allow("ProjectOwner")]),
            ]),
            table("SpanItemV3")?,
            OperationKind::Read,
        )
        .await?;
    assert_eq!(caller.readable_resource_ids, None);
    assert_eq!(caller.blocked_resource_ids, vec!["ai-svc-1111".to_string()]);

    // Nothing to read anywhere: refused.
    let caller = scopes
        .scope_to_table(
            member_across(vec![(P, vec![allow("ReadIncident")])]),
            log,
            OperationKind::Read,
        )
        .await?;
    assert!(caller.allowed_project_ids.is_empty());
    assert!(
        authorize_and_scope_query(&caller, log, OperationKind::Read, &mut Map::new(), &[]).is_err()
    );

    // A table whose rows name no resource is read whole where it may be.
    let caller = scopes
        .scope_to_table(
            member_across(vec![
                (P, vec![allow("ProjectOwner")]),
                (P2, vec![allow("ReadIncident")]),
            ]),
            table("AuditLogV2")?,
            OperationKind::Read,
        )
        .await?;
    assert_eq!(caller.allowed_project_ids, vec![P]);
    assert_eq!(caller.readable_resource_ids, None);

    // A write across projects is left to be refused.
    let across = member_across(vec![(P, vec![labelled("ProjectOwner", &[L1])])]);
    let caller = scopes
        .scope_to_table(across.clone(), log, OperationKind::Create)
        .await?;
    assert_eq!(caller.allowed_project_ids, across.allowed_project_ids);
    assert_eq!(caller.readable_resource_ids, None);
    Ok(())
}

#[tokio::test]
async fn a_lookup_that_failed_fails_the_read() -> TestResult {
    let scopes = ReadScopes::new(Arc::new(FailingStore));
    let log = table("LogItemV3")?;
    for rows in [
        vec![labelled("ReadTelemetryServiceLog", &[L1])],
        vec![owned("ReadTelemetryServiceLog", None)],
    ] {
        let failed = scopes
            .scope_to_table(member(rows), log, OperationKind::Read)
            .await;
        assert!(matches!(failed, Err(AnalyticsApiError::Internal(_))));
    }
    let failed = scopes
        .scope_to_table(
            member(vec![allow("ProjectMember")]),
            table("SpanItemV3")?,
            OperationKind::Read,
        )
        .await;
    assert!(matches!(failed, Err(AnalyticsApiError::Internal(_))));
    Ok(())
}

/// A store whose every lookup fails.
struct FailingStore;

#[async_trait]
impl ResourceScopeStore for FailingStore {
    async fn owned_ids(
        &self,
        _owner: &OwnerTableEntry,
        _project_id: &str,
        _user_id: Option<&str>,
        _team_ids: &[String],
    ) -> Result<Vec<String>, String> {
        Err("owners".to_string())
    }

    async fn labelled_ids(
        &self,
        _kind: &OwnerTableEntry,
        _project_id: &str,
        _label_ids: &[String],
    ) -> Result<Vec<String>, String> {
        Err("labels".to_string())
    }

    async fn ai_connections(&self, _project_id: &str) -> Result<Vec<AiConnection>, String> {
        Err("connections".to_string())
    }
}

#[test]
fn the_kinds_of_resource_a_scope_reads_are_nodes() -> TestResult {
    // Node's labels scenario looks every kind that can own telemetry up.
    let fixture = fixture()?;
    let kinds: BTreeSet<String> = fixture["scopes"]["labels"]["readable"]
        .as_array()
        .ok_or("a list")?
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|id| id.split('|').next().map(ToString::to_string))
        .collect();
    let ours: BTreeSet<String> = ou_db_pg::OwnerTableRegistry::ALL
        .iter()
        .filter(|entry| entry.can_own_telemetry)
        .map(|entry| entry.table_name.to_lowercase())
        .collect();
    assert_eq!(ours, kinds);
    Ok(())
}
