//! Read scopes worked out as Node's `ModelPermission.getReadScope` works them
//! out. `fixtures/node_read_scopes.json` holds Node's answers for the rows
//! below, with its lookups stubbed to name what they were asked for; the store
//! here names resources the same way, so the two answers can be compared.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::TelemetryReadScopes;
use ou_analytics_api::read_scope::{
    LabelledTable, PgResourceScopeStore, ReadScopes, ResourceScopeStore,
};
use ou_analytics_api::scope::{
    authorize_and_scope_query, authorize_and_scope_query_with_columns,
    check_create_row_scope_with_spec, owned_through_for_table, reaches_rows_of_no_resource,
    CallerContext, CheckedColumns, OperationKind, OwnedThroughSpec, ScopeError,
    OWNED_THROUGH_REGISTRY,
};
use ou_analytics_api::AnalyticsApiError;
use ou_db_ch::{StatementGenerator, QUERY_OR_GROUPS_KEY};
use ou_db_pg::ai_tool_services::COMPANY_TOOL_PROVIDERS;
use ou_db_pg::deleted_resource_limits::has_telemetry;
use ou_db_pg::{
    HeldPermissions, InteractionProps, OwnerTableEntry, PermissionScope, PlanType, ReadAudience,
    UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_ch_table, ChTableDescriptor};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const P: &str = "11111111-1111-1111-1111-111111111111";
const P2: &str = "33333333-3333-3333-3333-333333333333";
const P3: &str = "44444444-4444-4444-4444-444444444444";
const U: &str = "22222222-2222-2222-2222-222222222222";
const L1: &str = "aaaaaaaa-0000-0000-0000-000000000001";
const L2: &str = "aaaaaaaa-0000-0000-0000-000000000002";
const T1: &str = "bbbbbbbb-0000-0000-0000-000000000001";
const T2: &str = "bbbbbbbb-0000-0000-0000-000000000002";
/// A service kept from one of the readers of what a run of OneUptime's own writes.
const SET_APART: &str = "cccccccc-0000-0000-0000-000000000001";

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
        kind: &LabelledTable,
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

    /// A block is named as a grant is: Node looks both up the same way.
    async fn blocked_ids(
        &self,
        kind: &LabelledTable,
        project_id: &str,
        label_ids: &[String],
    ) -> Result<Vec<String>, String> {
        self.labelled_ids(kind, project_id, label_ids).await
    }

    async fn restricted_ai_services(&self, project_id: &str) -> Result<Vec<String>, String> {
        self.lookups
            .lock()
            .push(format!("ai {}", short(project_id)));
        Ok(vec![format!("ai-svc-{}", &project_id[..4])])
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
        "../fixtures/node_read_scopes.json"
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
    let expected_block_error = fixture["scopes"]["table-block"]["error"]
        .as_str()
        .ok_or("table-block error in fixture")?;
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
        let err = refusal
            .err()
            .ok_or_else(|| format!("expected refusal for {scenario}"))?;
        if scenario == "table-block" {
            assert_eq!(err.to_string(), expected_block_error);
        }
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

/// A run of OneUptime's own in `P` whose report others read (`ReadAudience`): `SET_APART` is kept
/// from one of them.
fn run_for_others() -> Result<CallerContext, uuid::Error> {
    let audience = ReadAudience {
        telemetry_blocked_ids: vec![SET_APART.to_string()],
        ..ReadAudience::of_project(Uuid::parse_str(P)?)
    };
    Ok(CallerContext {
        interaction_props: Some(audience.read_props()),
        ..CallerContext::root(P)
    })
}

#[tokio::test]
async fn what_a_run_reads_for_others_leaves_out_what_is_set_apart_from_one_of_them() -> TestResult {
    let store = Arc::new(NamingStore::default());
    let scopes = ReadScopes::new(Arc::clone(&store) as Arc<dyn ResourceScopeStore>);
    // What `caller` reads of `table`, and the rows its query asks for.
    let asked = |caller: CallerContext, table: &'static ChTableDescriptor, op: OperationKind| {
        let scopes = &scopes;
        async move {
            let caller = scopes.scope_to_table(caller, table, op).await?;
            let mut query = Map::new();
            let scope = authorize_and_scope_query(&caller, table, op, &mut query, &[])?;
            Ok::<_, AnalyticsApiError>((scope, Value::Object(query).to_string()))
        }
    };
    let read = OperationKind::Read;
    for name in [
        "LogItemV3",
        "MetricItemV3",
        "ExceptionItemV3",
        "ProfileItemV3",
        "MonitorLogV4",
        "CloudCostV1",
    ] {
        let (scope, query) = asked(run_for_others()?, table(name)?, read).await?;
        assert_eq!(scope.readable_ids, None, "{name}");
        assert_eq!(scope.blocked_ids, vec![SET_APART.to_string()], "{name}");
        assert!(query.contains(SET_APART), "{name}: {query}");
    }
    assert!(store.lookups().is_empty());

    // What a company's people wrote to its AI tools is read by its owners and admins alone.
    let spans = table("SpanItemV3")?;
    let (scope, query) = asked(run_for_others()?, spans, read).await?;
    assert_eq!(
        scope.blocked_ids,
        vec!["ai-svc-1111".to_string(), SET_APART.to_string()]
    );
    assert!(query.contains("ai-svc-1111"), "{query}");

    // Asked for by its id, it is not found.
    let caller = scopes
        .scope_to_table(run_for_others()?, spans, read)
        .await?;
    let mut query = Map::new();
    query.insert("primaryEntityId".to_string(), Value::from(SET_APART));
    authorize_and_scope_query(&caller, spans, read, &mut query, &[])?;
    assert!(
        !Value::Object(query).to_string().contains(SET_APART),
        "a resource set apart was asked for"
    );

    // Rows that name no resource are read whole, and what the run writes is not held to its
    // readers.
    let (scope, _) = asked(run_for_others()?, table("AuditLogV2")?, read).await?;
    assert!(scope.is_project_wide());
    for op in [
        OperationKind::Create,
        OperationKind::Update,
        OperationKind::Delete,
    ] {
        let (scope, _) = asked(run_for_others()?, spans, op).await?;
        assert!(scope.is_project_wide(), "{op:?}");
    }

    // What OneUptime reads for itself is every row there is. Readers on a person's own request
    // are nobody's: they are held to their permissions, as ever.
    let (scope, _) = asked(CallerContext::root(P), spans, read).await?;
    assert!(scope.is_project_wide());
    assert!(CallerContext::root(P).may_read_llm_restricted());
    assert!(!run_for_others()?.may_read_llm_restricted());
    let person = CallerContext {
        interaction_props: run_for_others()?.interaction_props,
        ..member(vec![allow("ProjectMember")])
    };
    let (scope, _) = asked(person, table("LogItemV3")?, read).await?;
    assert!(scope.is_project_wide());
    Ok(())
}

/// What a query of the changes holds where `accounts` are left out: the changes that name none of
/// them, and those made to a resource that OneUptime lists.
fn changes_outside(accounts: &[&str]) -> Value {
    json!([
        { "attributes": { "oneuptime.cloud_account.id": { "_type": "IncludesNone", "value": accounts } } },
        { "attributes": { "oneuptime.resource.id": { "_type": "NotNull" } } },
    ])
}

/// A change made in the cloud names its account in an attribute and no resource as its own, so an
/// account that a label sets apart is left out by that attribute, for the people the label keeps
/// it from and for a run whose report they read (#18873).
#[tokio::test]
async fn changes_in_a_cloud_account_set_apart_are_left_out() -> TestResult {
    const ACCOUNT: &str = "cccccccc-0000-0000-0000-000000000002";
    let (changes, logs, read) = (
        table("ChangeEventV1")?,
        table("LogItemV3")?,
        OperationKind::Read,
    );
    let store = Arc::new(NamingStore::default());
    let scopes = ReadScopes::new(Arc::clone(&store) as Arc<dyn ResourceScopeStore>);
    let asked = |caller: CallerContext, table: &'static ChTableDescriptor, op: OperationKind| {
        let scopes = &scopes;
        async move {
            let caller = scopes.scope_to_table(caller, table, op).await?;
            let mut query = Map::new();
            authorize_and_scope_query(&caller, table, op, &mut query, &[])?;
            Ok::<_, AnalyticsApiError>(query)
        }
    };

    // Whoever holds no block reads them all, and nothing is looked up for it.
    let everything = asked(member(vec![allow("Viewer")]), changes, read).await?;
    assert!(!everything.contains_key(QUERY_OR_GROUPS_KEY));
    assert!(store.lookups().is_empty());

    // A block takes the accounts away that carry its labels.
    let blocked = || vec![allow("Viewer"), block("Viewer", &[L2])];
    let of_label = |project: &str| format!("cloudaccount|labels={L2}|{project}");
    let query = asked(member(blocked()), changes, read).await?;
    assert_eq!(query[QUERY_OR_GROUPS_KEY], changes_outside(&[&of_label(P)]));

    // Each project of a read across several by its own labels.
    let across = member_across(vec![(P, blocked()), (P2, vec![allow("Viewer")])]);
    let query = asked(across, changes, read).await?;
    let narrowed = branch_of(&query, P)?;
    assert_eq!(
        narrowed[QUERY_OR_GROUPS_KEY],
        changes_outside(&[&of_label(P)])
    );
    let whole = branch_of(&query, P2)?;
    assert!(whole.get(QUERY_OR_GROUPS_KEY).is_none(), "{whole}");
    let sql = StatementGenerator::new(changes, "oneuptime")
        .to_exists_statement(&query)?
        .statement
        .sql;
    assert!(sql.contains(" NOT IN "), "{sql}");

    // A run that others read about: also when no other resource is set apart. A blank id would
    // stand for the changes that name no account.
    let run = |telemetry: &[&str]| {
        let ids = |ids: &[&str]| ids.iter().map(ToString::to_string).collect();
        let audience = ReadAudience {
            telemetry_blocked_ids: ids(telemetry),
            cloud_account_blocked_ids: ids(&[&ACCOUNT.to_uppercase(), " "]),
            ..ReadAudience::of_project(Uuid::parse_str(P)?)
        };
        Ok::<_, uuid::Error>(CallerContext {
            interaction_props: Some(audience.read_props()),
            ..CallerContext::root(P)
        })
    };
    let query = asked(run(&[])?, changes, read).await?;
    assert_eq!(query[QUERY_OR_GROUPS_KEY], changes_outside(&[ACCOUNT]));
    assert!(!query.contains_key("primaryEntityId"));
    let query = asked(run(&[SET_APART])?, changes, read).await?;
    assert_eq!(query[QUERY_OR_GROUPS_KEY], changes_outside(&[ACCOUNT]));
    assert_eq!(query["primaryEntityId"]["value"], json!([SET_APART]));

    // Nothing else names an account so, and what the run writes is not held to its readers.
    let query = asked(run(&[SET_APART])?, logs, read).await?;
    assert!(!query.contains_key(QUERY_OR_GROUPS_KEY));
    let query = asked(run(&[])?, changes, OperationKind::Create).await?;
    assert!(!query.contains_key(QUERY_OR_GROUPS_KEY));

    // What an account cost is the account's own.
    let query = asked(run(&[])?, table("CloudCostV1")?, read).await?;
    assert!(
        Value::Object(query).to_string().contains(ACCOUNT),
        "the costs of the account were asked for"
    );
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

#[tokio::test]
async fn company_tool_services_are_restricted_unless_everyone_reads_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fixture = fixture()?;
    let providers: Vec<String> = serde_json::from_value(fixture["companyToolProviders"].clone())?;
    assert_eq!(providers, COMPANY_TOOL_PROVIDERS.to_vec());
    let project = Uuid::parse_str(P)?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P', 'p')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let services = BTreeMap::from(["a", "b", "c", "d", "e"].map(|letter| {
        let name = format!("svc-{letter}");
        (name, Uuid::new_v4())
    }));
    for (name, id) in &services {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $3)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    // The rows the Node script asks about; a null is no text here.
    let (claude, copilot) = (providers[0].as_str(), providers[1].as_str());
    let rows = [
        ("svc-b", claude, "admins"),
        ("svc-a", copilot, ""),
        ("svc-c", claude, "everyone"),
        ("svc-d", "OpenAI", "admins"),
        ("svc-e", "", ""),
        ("", claude, ""),
        ("svc-b", copilot, "Everyone"),
    ];
    for (service, provider, readers) in rows {
        sqlx::query(
            r#"INSERT INTO "LlmObservabilityConnection"
                   ("version", "projectId", "name", "provider", "secrets", "serviceId", "conversationReaders")
               VALUES (1, $1, 'AI', $2, '', $3, $4)"#,
        )
        .bind(project)
        .bind(provider)
        .bind(services.get(service))
        .bind(readers)
        .execute(&pool)
        .await?;
    }
    let node: Vec<String> = serde_json::from_value(fixture["restrictedOfRows"].clone())?;
    let mut expected: Vec<String> = node
        .iter()
        .filter_map(|name| services.get(name))
        .map(Uuid::to_string)
        .collect();
    expected.sort();
    assert_eq!(expected.len(), node.len());
    let store = PgResourceScopeStore::new(pool);
    assert_eq!(store.restricted_ai_services(P).await?, expected);
    assert!(store.restricted_ai_services(P2).await?.is_empty());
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

    // Read whole in one project and narrowed in another: each project keeps its
    // own scope in `project_scopes`, and `authorize_and_scope_query` emits OR
    // branches (`$or`) so whole-project rows in P are never dropped.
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
    assert_eq!(caller.project_scopes[P].readable_resource_ids, None);
    let p2_readable = shortened(
        caller.project_scopes[P2]
            .readable_resource_ids
            .as_deref()
            .unwrap_or_default(),
    );
    assert_eq!(p2_readable.len(), 19);
    assert!(p2_readable.iter().all(|id| id.ends_with("|P2")));

    let mut mixed_query = Map::new();
    authorize_and_scope_query(&caller, log, OperationKind::Read, &mut mixed_query, &[])?;
    assert_eq!(
        mixed_query["projectId"]["value"],
        serde_json::json!([P, P2])
    );
    let branches = mixed_query[QUERY_OR_GROUPS_KEY]
        .as_array()
        .ok_or("expected $or branches for mixed whole + narrowed multi-project read")?;
    assert_eq!(branches.len(), 2);
    assert_eq!(branches[0]["projectId"], serde_json::json!(P));
    assert!(branches[0].get("primaryEntityId").is_none());
    assert_eq!(branches[1]["projectId"], serde_json::json!(P2));
    assert_eq!(branches[1]["primaryEntityId"]["_type"], "Includes");
    // Verify the OR query compiles cleanly into parameterized ClickHouse SQL.
    let where_stmt =
        StatementGenerator::new(log, "oneuptime").to_where_statement(&mixed_query, None)?;
    assert!(where_stmt.sql.contains(" OR "), "{}", where_stmt.sql);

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

/// The branch of a query read across projects that reads `project`'s rows.
fn branch_of<'a>(query: &'a Map<String, Value>, project: &str) -> Result<&'a Value, String> {
    query[QUERY_OR_GROUPS_KEY]
        .as_array()
        .and_then(|branches| {
            branches
                .iter()
                .find(|branch| branch["projectId"] == project)
        })
        .ok_or_else(|| format!("no branch reads {project}: {query:?}"))
}

/// A read across projects holds each project to its own grants alone, whatever the order of
/// the projects: Node's `addTenantScopeToQuery` shared one query among them, so a project took
/// the filters of the projects before it (#14003) - narrowed in one project, a person read
/// nothing more in a project that let them read everything; with Owned grants in both, the
/// second matched no resource.
#[tokio::test]
async fn a_project_read_across_projects_never_takes_the_filters_of_the_projects_before_it(
) -> TestResult {
    let log = table("LogItemV3")?;
    let scopes = ReadScopes::new(Arc::new(NamingStore::default()));

    // Narrowed by a label in the first project, allowed everything in the second.
    let caller = scopes
        .scope_to_table(
            member_across(vec![
                (P, vec![labelled("ReadTelemetryServiceLog", &[L1])]),
                (P2, vec![allow("ProjectMember")]),
            ]),
            log,
            OperationKind::Read,
        )
        .await?;
    assert_eq!(caller.project_scopes[P2].readable_resource_ids, None);
    let narrowed = shortened(
        caller.project_scopes[P]
            .readable_resource_ids
            .as_deref()
            .unwrap_or_default(),
    );
    assert!(!narrowed.is_empty());
    assert!(narrowed.iter().all(|id| id.ends_with("|P")), "{narrowed:?}");
    let mut query = Map::new();
    authorize_and_scope_query(&caller, log, OperationKind::Read, &mut query, &[])?;
    let whole = branch_of(&query, P2)?;
    assert!(whole.get("primaryEntityId").is_none(), "{whole}");
    let first = branch_of(&query, P)?;
    assert_eq!(first["primaryEntityId"]["_type"], "Includes");

    // Owned grants in both projects, through teams of each: each project reads the resources
    // it owns, and only those.
    let caller = scopes
        .scope_to_table(
            member_across(vec![
                (P, vec![owned("ReadTelemetryServiceLog", Some(T1))]),
                (P2, vec![owned("ReadTelemetryServiceLog", Some(T2))]),
            ]),
            log,
            OperationKind::Read,
        )
        .await?;
    // Each project's own id aside (its own rows), every resource read is one it owns.
    let projects = [(P, "P", "|P", "teams=T1"), (P2, "P2", "|P2", "teams=T2")];
    for (project, own, suffix, team) in projects {
        let read = shortened(
            caller.project_scopes[project]
                .readable_resource_ids
                .as_deref()
                .unwrap_or_default(),
        );
        let owned: Vec<&String> = read.iter().filter(|id| id.as_str() != own).collect();
        assert!(!owned.is_empty(), "{project}");
        assert!(
            owned
                .iter()
                .all(|id| id.ends_with(suffix) && (id.contains("user=U") || id.contains(team))),
            "{project}: {read:?}"
        );
    }
    let mut query = Map::new();
    authorize_and_scope_query(&caller, log, OperationKind::Read, &mut query, &[])?;
    for (project, own, suffix, _) in projects {
        let branch = branch_of(&query, project)?;
        let ids: Vec<String> = branch["primaryEntityId"]["value"]
            .as_array()
            .ok_or_else(|| format!("{project}'s branch names no resources: {branch}"))?
            .iter()
            .filter_map(Value::as_str)
            .map(short)
            .collect();
        assert!(!ids.is_empty(), "{project}");
        assert!(
            ids.iter()
                .filter(|id| id.as_str() != own)
                .all(|id| id.ends_with(suffix)),
            "{project}: {ids:?}"
        );
    }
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
        _kind: &LabelledTable,
        _project_id: &str,
        _label_ids: &[String],
    ) -> Result<Vec<String>, String> {
        Err("labels".to_string())
    }

    async fn blocked_ids(
        &self,
        _kind: &LabelledTable,
        _project_id: &str,
        _label_ids: &[String],
    ) -> Result<Vec<String>, String> {
        Err("labels".to_string())
    }

    async fn restricted_ai_services(&self, _project_id: &str) -> Result<Vec<String>, String> {
        Err("connections".to_string())
    }
}

/// Whatever a telemetry table's rows belong to, who reads them is limited by it, also once it is
/// deleted (#18735).
#[test]
fn every_kind_that_owns_telemetry_is_noted_when_it_is_deleted() {
    for owned in OWNED_THROUGH_REGISTRY {
        assert!(has_telemetry(owned.parent_model), "{}", owned.parent_model);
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

#[tokio::test]
async fn refusal_words_match_node_for_missing_blocks_nobody_and_multi_project() -> TestResult {
    let log = table("LogItemV3")?;
    let audit = table("AuditLogV2")?;
    let cost = table("CloudCostV1")?;
    let scopes = ReadScopes::new(Arc::new(NamingStore::default()));

    // Missing permission names the records and the granting permission titles.
    let caller = member(vec![allow("ReadIncident")]);
    let err = authorize_and_scope_query(&caller, log, OperationKind::Read, &mut Map::new(), &[])
        .err()
        .ok_or("expected missing permission refusal")?;
    let msg = err.to_string();
    assert!(
        msg.contains("You do not have permission to read logs"),
        "{msg}"
    );
    assert!(msg.contains("Read Logs"), "{msg}");
    assert!(msg.contains("Project Member"), "{msg}");

    // Multi-team block names every blocking team in Node's exact clause format.
    let multi_team_block = member(vec![
        allow("ProjectMember"),
        row(
            "ReadTelemetryServiceLog",
            Row {
                block: true,
                team: Some((T1, "Night Shift")),
                ..Row::default()
            },
        ),
        row(
            "ReadTelemetryServiceLog",
            Row {
                block: true,
                team: Some((T2, "On-Call")),
                ..Row::default()
            },
        ),
    ]);
    let err = authorize_and_scope_query(
        &multi_team_block,
        log,
        OperationKind::Read,
        &mut Map::new(),
        &[],
    )
    .err()
    .ok_or("expected multi-team block refusal")?;
    assert_eq!(
        err.to_string(),
        "You are not authorized to read Log because Read Logs is in the \"Night Shift\", \"On-Call\" teams' permission block list."
    );

    // Unnamed-team block uses Node's fallback phrasing.
    let unnamed_block = member(vec![
        allow("ProjectMember"),
        block("ReadTelemetryServiceLog", &[]),
    ]);
    let err = authorize_and_scope_query(
        &unnamed_block,
        log,
        OperationKind::Read,
        &mut Map::new(),
        &[],
    )
    .err()
    .ok_or("expected unnamed team block refusal")?;
    assert_eq!(
        err.to_string(),
        "You are not authorized to read Log because Read Logs is in your team's permission block list."
    );

    // Empty-permission tables emit Node's nobody-may refusal.
    let owner = CallerContext {
        can_write: true,
        ..member(vec![allow("ProjectOwner")])
    };
    let err = authorize_and_scope_query(&owner, audit, OperationKind::Delete, &mut Map::new(), &[])
        .err()
        .ok_or("expected AuditLog delete refusal")?;
    assert_eq!(
        err.to_string(),
        "Audit Log records cannot be deleted through the Dashboard or the API: OneUptime keeps them itself."
    );
    let err = authorize_and_scope_query(&owner, cost, OperationKind::Create, &mut Map::new(), &[])
        .err()
        .ok_or("expected CloudCost create refusal")?;
    assert_eq!(
        err.to_string(),
        "Cloud Cost records cannot be created through the Dashboard or the API: OneUptime keeps them itself."
    );

    // Read-for-write refusal: blocked read vs missing read.
    let create_only_blocked_read = CallerContext {
        can_write: true,
        ..member(vec![
            allow("CreateTelemetryServiceLog"),
            allow("ReadTelemetryServiceLog"),
            row(
                "ReadTelemetryServiceLog",
                Row {
                    block: true,
                    team: Some((T1, "Night Shift")),
                    ..Row::default()
                },
            ),
        ])
    };
    let err = authorize_and_scope_query(
        &create_only_blocked_read,
        log,
        OperationKind::Create,
        &mut Map::new(),
        &[],
    )
    .err()
    .ok_or("expected read-for-write blocked refusal")?;
    assert_eq!(
        err.to_string(),
        "You are not authorized to create Log because you may not read it: Read Logs is in the \"Night Shift\" team's permission block list."
    );

    let create_only_no_read = CallerContext {
        can_write: true,
        ..member(vec![allow("CreateTelemetryServiceLog")])
    };
    let err = authorize_and_scope_query(
        &create_only_no_read,
        log,
        OperationKind::Create,
        &mut Map::new(),
        &[],
    )
    .err()
    .ok_or("expected read-for-write missing refusal")?;
    assert!(
        err.to_string()
            .contains("You do not have permission to create logs: creating a record needs permission to read it too."),
        "{err}"
    );

    // Multi-project read refused everywhere reports the LAST project's refusal.
    let multi = scopes
        .scope_to_table(
            member_across(vec![
                (P, vec![allow("ReadIncident")]),
                (
                    P2,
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
            ]),
            log,
            OperationKind::Read,
        )
        .await?;
    let err = authorize_and_scope_query(&multi, log, OperationKind::Read, &mut Map::new(), &[])
        .err()
        .ok_or("expected multi-project last-project refusal")?;
    assert_eq!(
        err.to_string(),
        "You are not authorized to read Log because Read Logs is in the \"Night Shift\" team's permission block list."
    );

    Ok(())
}

#[tokio::test]
async fn column_denials_protect_retention_date_and_narrow_rum_columns() -> TestResult {
    let scopes = ReadScopes::new(Arc::new(NamingStore::default()));
    let log = table("LogItemV3")?;
    let span = table("SpanItemV3")?;
    let audit = table("AuditLogV2")?;
    let rum_session = table("RumSessionV1")?;
    let rum_chunk = table("RumSessionChunkV1")?;

    // 1. `retentionDate` is denied to every non-admin caller across tables on
    //    query, select, sort (422) and create/update (400).
    for tbl in [log, span, audit] {
        let owner = scopes
            .scope_to_table(
                member(vec![allow("ProjectOwner")]),
                tbl,
                OperationKind::Read,
            )
            .await?;
        assert!(
            owner.denied_columns.contains("retentionDate"),
            "{} should deny retentionDate",
            tbl.table_name
        );

        let err = authorize_and_scope_query_with_columns(
            &owner,
            tbl,
            OperationKind::Read,
            &mut Map::new(),
            CheckedColumns {
                query: &["retentionDate".to_string()],
                select: &[],
                sort: &[],
            },
        )
        .err()
        .ok_or("expected retentionDate query refusal")?;
        assert!(matches!(err, ScopeError::NotAuthorized(_)), "{err:?}");
        assert_eq!(
            err.to_string(),
            "You do not have permissions to query on - retentionDate. No permission allows it: the column cannot be filtered on through the API."
        );

        let err = authorize_and_scope_query_with_columns(
            &owner,
            tbl,
            OperationKind::Read,
            &mut Map::new(),
            CheckedColumns {
                query: &[],
                select: &["retentionDate".to_string()],
                sort: &[],
            },
        )
        .err()
        .ok_or("expected retentionDate select refusal")?;
        assert!(matches!(err, ScopeError::NotAuthorized(_)), "{err:?}");
        assert_eq!(
            err.to_string(),
            "You do not have permissions to select on - retentionDate. No permission allows it: the column is not readable through the API."
        );

        let err = authorize_and_scope_query_with_columns(
            &owner,
            tbl,
            OperationKind::Read,
            &mut Map::new(),
            CheckedColumns {
                query: &[],
                select: &[],
                sort: &["retentionDate".to_string()],
            },
        )
        .err()
        .ok_or("expected retentionDate sort refusal")?;
        assert!(matches!(err, ScopeError::NotAuthorized(_)), "{err:?}");
        assert_eq!(
            err.to_string(),
            "You do not have permissions to sort on - retentionDate. No permission allows it: a list cannot be sorted by the column through the API."
        );
    }

    // Create with `retentionDate` -> BadData (ColumnWriteRefusedException, 400).
    let owner_create = CallerContext {
        can_write: true,
        ..member(vec![allow("ProjectOwner")])
    };
    let err = authorize_and_scope_query(
        &owner_create,
        log,
        OperationKind::Create,
        &mut Map::new(),
        &["retentionDate".to_string()],
    )
    .err()
    .ok_or("expected retentionDate create refusal")?;
    assert!(matches!(err, ScopeError::BadData(_)), "{err:?}");
    assert!(
        err.to_string()
            .contains("User is not allowed to create on retentionDate column of Log"),
        "{err}"
    );

    // 2. RumSessionV1.{identifiedUserLabel,identifiedUserTraits} have narrower ACLs
    //    than the table: ReadRumSessionReplay is refused, while ProjectOwner /
    //    ReadRumSessionReplayPayload are allowed.
    let meta_reader = scopes
        .scope_to_table(
            member(vec![allow("ReadRumSessionReplay")]),
            rum_session,
            OperationKind::Read,
        )
        .await?;
    assert!(meta_reader.denied_columns.contains("identifiedUserLabel"));
    assert!(meta_reader.denied_columns.contains("identifiedUserTraits"));
    assert!(!meta_reader.denied_columns.contains("sessionId"));

    for col in ["identifiedUserLabel", "identifiedUserTraits"] {
        let err = authorize_and_scope_query_with_columns(
            &meta_reader,
            rum_session,
            OperationKind::Read,
            &mut Map::new(),
            CheckedColumns {
                query: &[],
                select: &[col.to_string()],
                sort: &[],
            },
        )
        .err()
        .ok_or_else(|| format!("expected refusal on RumSessionV1.{col}"))?;
        assert!(matches!(err, ScopeError::NotAuthorized(_)), "{err:?}");
        assert!(
            err.to_string().contains(col) && err.to_string().contains("Project Owner"),
            "{err}"
        );
    }

    let payload_reader = scopes
        .scope_to_table(
            member(vec![
                allow("ReadRumSessionReplay"),
                allow("ReadRumSessionReplayPayload"),
            ]),
            rum_session,
            OperationKind::Read,
        )
        .await?;
    assert!(!payload_reader
        .denied_columns
        .contains("identifiedUserLabel"));
    assert!(!payload_reader
        .denied_columns
        .contains("identifiedUserTraits"));
    authorize_and_scope_query_with_columns(
        &payload_reader,
        rum_session,
        OperationKind::Read,
        &mut Map::new(),
        CheckedColumns {
            query: &[],
            select: &[
                "identifiedUserLabel".to_string(),
                "identifiedUserTraits".to_string(),
            ],
            sort: &[],
        },
    )?;

    // 3. RumSessionChunkV1.payload is denied to ReadRumSessionReplay, allowed to
    //    ReadRumSessionReplayPayload.
    let chunk_meta = scopes
        .scope_to_table(
            member(vec![allow("ReadRumSessionReplay")]),
            rum_chunk,
            OperationKind::Read,
        )
        .await?;
    assert!(chunk_meta.denied_columns.contains("payload"));
    let err = authorize_and_scope_query_with_columns(
        &chunk_meta,
        rum_chunk,
        OperationKind::Read,
        &mut Map::new(),
        CheckedColumns {
            query: &[],
            select: &["payload".to_string()],
            sort: &[],
        },
    )
    .err()
    .ok_or("expected refusal on RumSessionChunkV1.payload")?;
    assert!(err.to_string().contains("payload"), "{err}");

    let chunk_payload = scopes
        .scope_to_table(
            member(vec![
                allow("ReadRumSessionReplay"),
                allow("ReadRumSessionReplayPayload"),
            ]),
            rum_chunk,
            OperationKind::Read,
        )
        .await?;
    assert!(!chunk_payload.denied_columns.contains("payload"));

    // 4. Multi-project column denial drops only the project denying the column,
    //    and refuses if no project allows it.
    let multi_rum = scopes
        .scope_to_table(
            member_across(vec![
                (P, vec![allow("ProjectOwner")]),
                (P2, vec![allow("ReadRumSessionReplay")]),
            ]),
            rum_session,
            OperationKind::Read,
        )
        .await?;
    let mut query = Map::new();
    authorize_and_scope_query_with_columns(
        &multi_rum,
        rum_session,
        OperationKind::Read,
        &mut query,
        CheckedColumns {
            query: &[],
            select: &["identifiedUserLabel".to_string()],
            sort: &[],
        },
    )?;
    assert_eq!(query["projectId"]["value"], serde_json::json!([P]));

    let multi_rum_denied = scopes
        .scope_to_table(
            member_across(vec![
                (P, vec![allow("ReadRumSessionReplay")]),
                (P2, vec![allow("ReadRumSessionReplay")]),
            ]),
            rum_session,
            OperationKind::Read,
        )
        .await?;
    let err = authorize_and_scope_query_with_columns(
        &multi_rum_denied,
        rum_session,
        OperationKind::Read,
        &mut Map::new(),
        CheckedColumns {
            query: &[],
            select: &["identifiedUserLabel".to_string()],
            sort: &[],
        },
    )
    .err()
    .ok_or("expected multi-project column refusal")?;
    assert!(err.to_string().contains("identifiedUserLabel"), "{err}");

    // 5. Client-supplied `$or` in query is rejected with BadData (400).
    let owner = member(vec![allow("ProjectOwner")]);
    let mut injected = Map::new();
    injected.insert(
        QUERY_OR_GROUPS_KEY.to_string(),
        serde_json::json!([{"projectId": P2}]),
    );
    let err = authorize_and_scope_query(&owner, log, OperationKind::Read, &mut injected, &[])
        .err()
        .ok_or("expected client $or rejection")?;
    assert!(matches!(err, ScopeError::BadData(_)), "{err:?}");

    Ok(())
}

#[test]
fn reaches_rows_of_no_resource_matches_node_on_create_scope() -> TestResult {
    let log = table("LogItemV3")?;
    let base_spec = owned_through_for_table("LogItemV3").ok_or("LogItemV3 owned-through")?;
    let unattributed_spec = OwnedThroughSpec {
        include_unattributed: true,
        ..*base_spec
    };
    let attributed_only_spec = OwnedThroughSpec {
        include_unattributed: false,
        ..*base_spec
    };

    // Owned read + Owned create reaches unattributed rows.
    let owned_rows = vec![
        owned("ReadTelemetryServiceLog", Some(T1)),
        owned("CreateTelemetryServiceLog", Some(T1)),
    ];
    let held_owned = HeldPermissions::from_rows(&owned_rows, &[]);
    assert!(reaches_rows_of_no_resource(
        &held_owned,
        log,
        OperationKind::Read
    ));
    assert!(reaches_rows_of_no_resource(
        &held_owned,
        log,
        OperationKind::Create
    ));
    let held_labels =
        HeldPermissions::from_rows(&[labelled("ReadTelemetryServiceLog", &[L1])], &[]);
    assert!(!reaches_rows_of_no_resource(
        &held_labels,
        log,
        OperationKind::Read
    ));

    let owned_caller = CallerContext {
        readable_resource_ids: Some(vec!["svc-1".to_string()]),
        writable_resource_ids: Some(vec!["svc-1".to_string()]),
        ..member(owned_rows)
    };
    let mut row_without_owner = Map::new();
    row_without_owner.insert("body".to_string(), serde_json::json!("project-wide event"));

    // Allowed when include_unattributed = true and both Read + Create reach unattributed rows.
    check_create_row_scope_with_spec(&owned_caller, log, &unattributed_spec, &row_without_owner)?;

    // Refused when include_unattributed = false.
    let err = check_create_row_scope_with_spec(
        &owned_caller,
        log,
        &attributed_only_spec,
        &row_without_owner,
    )
    .err()
    .ok_or("expected unattributed row refusal when include_unattributed = false")?;
    assert!(
        err.to_string()
            .contains("names no Service ID: that belongs to the whole project."),
        "{err}"
    );

    // Project-wide read + Owned create: both reach unattributed rows -> allowed.
    let wide_read_owned_create = CallerContext {
        readable_resource_ids: None,
        writable_resource_ids: Some(vec!["svc-1".to_string()]),
        ..member(vec![
            allow("ReadTelemetryServiceLog"),
            owned("CreateTelemetryServiceLog", Some(T1)),
        ])
    };
    check_create_row_scope_with_spec(
        &wide_read_owned_create,
        log,
        &unattributed_spec,
        &row_without_owner,
    )?;

    // Label-limited read + Owned create: Read does NOT reach unattributed rows -> refused.
    let label_read_owned_create = CallerContext {
        readable_resource_ids: Some(vec!["svc-1".to_string()]),
        writable_resource_ids: Some(vec!["svc-1".to_string()]),
        ..member(vec![
            labelled("ReadTelemetryServiceLog", &[L1]),
            owned("CreateTelemetryServiceLog", Some(T1)),
        ])
    };
    assert!(check_create_row_scope_with_spec(
        &label_read_owned_create,
        log,
        &unattributed_spec,
        &row_without_owner,
    )
    .is_err());

    // Owned read + Label-limited create: Create does NOT reach unattributed rows -> refused.
    let owned_read_label_create = CallerContext {
        readable_resource_ids: Some(vec!["svc-1".to_string()]),
        writable_resource_ids: Some(vec!["svc-1".to_string()]),
        ..member(vec![
            owned("ReadTelemetryServiceLog", Some(T1)),
            labelled("CreateTelemetryServiceLog", &[L1]),
        ])
    };
    assert!(check_create_row_scope_with_spec(
        &owned_read_label_create,
        log,
        &unattributed_spec,
        &row_without_owner,
    )
    .is_err());

    // Table-wide block prevents reaching unattributed rows even with Owned grant.
    let blocked_owned = HeldPermissions::from_rows(
        &[
            owned("ReadTelemetryServiceLog", Some(T1)),
            block("ReadTelemetryServiceLog", &[]),
        ],
        &[],
    );
    assert!(!reaches_rows_of_no_resource(
        &blocked_owned,
        log,
        OperationKind::Read
    ));

    Ok(())
}

/// #14600: `CloudCostV1` is owned through `CloudAccount`, which carries labels in
/// `CloudAccountLabel` without user/team owner tables. A label-limited grant or block must
/// resolve `CloudAccount` via `CloudAccountLabel` instead of returning an empty set.
#[tokio::test]
async fn cloud_cost_label_grants_and_blocks_resolve_cloud_accounts() -> TestResult {
    let labelled = LabelledTable::for_table("CloudAccount").ok_or("CloudAccount label table")?;
    assert_eq!(labelled.table_name, "CloudAccount");
    assert_eq!(labelled.join_table, "CloudAccountLabel");
    assert_eq!(labelled.source_fk, "cloudAccountId");
    assert_eq!(labelled.target_fk, "labelId");

    let cost = table("CloudCostV1")?;
    let store = Arc::new(NamingStore::default());
    let scopes = ReadScopes::new(Arc::clone(&store) as Arc<dyn ResourceScopeStore>);

    let granted = scopes
        .scope_to_table(
            member(vec![row(
                "CloudViewer",
                Row {
                    labels: &[L1],
                    scope: Some(PermissionScope::Labels),
                    ..Row::default()
                },
            )]),
            cost,
            OperationKind::Read,
        )
        .await?;
    assert_eq!(
        granted.readable_resource_ids,
        Some(vec![format!("cloudaccount|labels={L1}|{P}")])
    );
    assert!(granted.blocked_resource_ids.is_empty());

    let blocked = scopes
        .scope_to_table(
            member(vec![allow("CloudViewer"), block("CloudViewer", &[L2])]),
            cost,
            OperationKind::Read,
        )
        .await?;
    assert_eq!(blocked.readable_resource_ids, None);
    assert_eq!(
        blocked.blocked_resource_ids,
        vec![format!("cloudaccount|labels={L2}|{P}")]
    );
    assert_eq!(
        store.lookups(),
        vec!["labelled CloudAccount", "labelled CloudAccount"]
    );

    Ok(())
}

#[tokio::test]
async fn telemetry_read_scope_and_filter_enforce_billing_plan_and_unpaid_lockout() -> TestResult {
    let store = Arc::new(NamingStore::default());
    let billed = ReadScopes::new(Arc::clone(&store) as Arc<dyn ResourceScopeStore>)
        .with_billing_enabled(true);
    let unbilled = ReadScopes::new(Arc::clone(&store) as Arc<dyn ResourceScopeStore>)
        .with_billing_enabled(false);

    let make_props = |plan: Option<PlanType>, unpaid: bool, is_master_admin: bool| {
        let mut props = if is_master_admin {
            let mut p = InteractionProps::master_admin(Some(U.to_string()));
            p.tenant_id = Some(P.to_string());
            p
        } else {
            InteractionProps::for_user(U.to_string(), Some(P))
        };
        props.current_plan = plan;
        props.is_subscription_unpaid = unpaid;
        props.user_tenant_access_permission.insert(
            P.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        props
    };

    let exception_table = table("ExceptionItemV3")?;
    let audit_table = table("AuditLogV2")?;

    // Unpaid subscription: empty TelemetryScope and refused filter_of when billing is enabled.
    let unpaid = make_props(Some(PlanType::Enterprise), true, false);
    assert_eq!(
        billed.read_scope(&unpaid, "ExceptionItemV3").await?,
        ou_ai::TelemetryScope::nothing()
    );
    assert!(billed.filter_of(&unpaid, exception_table).await.is_err());
    // Same caller passes when billing is disabled.
    assert_eq!(
        unbilled.read_scope(&unpaid, "ExceptionItemV3").await?,
        ou_ai::TelemetryScope::project_wide()
    );

    // Free plan: AuditLogV2 (Enterprise) and RumSessionV1 (Growth) denied; ExceptionItemV3 allowed.
    let free = make_props(Some(PlanType::Free), false, false);
    assert_eq!(
        billed.read_scope(&free, "ExceptionItemV3").await?,
        ou_ai::TelemetryScope::project_wide()
    );
    assert_eq!(
        billed.read_scope(&free, "AuditLogV2").await?,
        ou_ai::TelemetryScope::nothing()
    );
    assert_eq!(
        billed.read_scope(&free, "RumSessionV1").await?,
        ou_ai::TelemetryScope::nothing()
    );
    assert!(billed.filter_of(&free, audit_table).await.is_err());

    // Unknown plan with tenant fails closed on plan-gated tables.
    let unknown_plan = make_props(None, false, false);
    assert_eq!(
        billed.read_scope(&unknown_plan, "AuditLogV2").await?,
        ou_ai::TelemetryScope::nothing()
    );
    assert!(billed.filter_of(&unknown_plan, audit_table).await.is_err());

    // Growth plan satisfies RumSessionV1 but not AuditLogV2; Enterprise satisfies both.
    let growth = make_props(Some(PlanType::Growth), false, false);
    assert_eq!(
        billed.read_scope(&growth, "RumSessionV1").await?,
        ou_ai::TelemetryScope::project_wide()
    );
    assert_eq!(
        billed.read_scope(&growth, "AuditLogV2").await?,
        ou_ai::TelemetryScope::nothing()
    );

    let enterprise = make_props(Some(PlanType::Enterprise), false, false);
    assert_eq!(
        billed.read_scope(&enterprise, "AuditLogV2").await?,
        ou_ai::TelemetryScope::project_wide()
    );
    assert!(billed.filter_of(&enterprise, audit_table).await.is_ok());

    // Master admin bypasses unpaid lockout and plan gates.
    let admin = make_props(Some(PlanType::Free), true, true);
    assert_eq!(
        billed.read_scope(&admin, "AuditLogV2").await?,
        ou_ai::TelemetryScope::project_wide()
    );

    Ok(())
}
