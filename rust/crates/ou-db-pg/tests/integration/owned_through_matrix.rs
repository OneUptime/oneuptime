//! Every model that takes its owners from another (`OWNED_THROUGH`: the models declared
//! `@OwnedThrough`, and the owner tables of every kind with owners): a caller whose grants on it
//! are all scoped to Owned reads, changes and deletes its rows only under a parent they or the
//! grants' team own, creates one only under such a parent, and moves one only to such a parent,
//! as Node's `OwnedScopePermission` and `CreateScopePermission` hold them - never a row under a
//! parent nobody of theirs owns, whatever else they may read. Each operation is asked where
//! Node's `narrowsRecords` says the scope narrows it and a grant the scope applies to lets it
//! through; a create every caller may make (`Public`) is granted over the whole project, as Node
//! reads every caller's global permissions, and so is let through under any parent. Run on the
//! in-memory executor, which weighs the conditions the SQL does.

use ou_db_pg::named_records::named_relations;
use ou_db_pg::{
    find_table, narrows_records, operational_wildcard_for, parent_access_rule, record_privacy,
    DatabaseRequestType, DbError, DeleteBy, InMemoryPgExecutor, InteractionProps, OwnedThrough,
    OwnerTableRegistry, PermissionScope, PgRow, PgService, PgServiceConfig, PlanType, RbacEngine,
    UpdateBy, UserPermission, UserTenantAccessPermission, OPERATIONAL_RESOURCE_WILDCARDS,
    OWNED_THROUGH, SCOPE_EXEMPT_PERMISSIONS,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "b2000000-0000-4000-8000-000000000001";
const CALLER: &str = "a2000000-0000-4000-8000-000000000001";
const TEAM: &str = "d2000000-0000-4000-8000-000000000001";
const OWNED_PARENT: &str = "c2000000-0000-4000-8000-000000000001";
const OTHER_PARENT: &str = "c2000000-0000-4000-8000-000000000002";
const OWNER_ROW: &str = "c2000000-0000-4000-8000-000000000003";
const COMPANION_PARENT: &str = "c2000000-0000-4000-8000-000000000004";
const UNDER_OWNED: &str = "e2000000-0000-4000-8000-000000000001";
const UNDER_OTHER: &str = "e2000000-0000-4000-8000-000000000002";
const UNDER_PROJECT: &str = "e2000000-0000-4000-8000-000000000003";
const UNDER_NONE: &str = "e2000000-0000-4000-8000-000000000004";
/// Of a link, the row whose other end is the owned parent.
const OWNED_AT_THE_OTHER_END: &str = "e2000000-0000-4000-8000-000000000005";

/// Permissions no scope applies to: every caller's, or a key's.
const NOT_SCOPED: &[&str] = &[
    "CurrentUser",
    "Public",
    "UnAuthorizedSsoUser",
    "ProjectApiKey",
];

/// The models no permission a scope applies to grants anything on: the server's alone, or each
/// person's own (`CurrentUser`), so no grant of a project's can be scoped to Owned on them.
const GRANTED_TO_NO_ROLE: &[&str] = &[
    "FormSubmissionFollower",
    "FormSubmissionMessage",
    "FormPrivateUserSession",
    "StatusPagePrivateUserSession",
    "UserOnCallLog",
    "UserOnCallLogTimeline",
    "DashboardPrivateUserSession",
];

const OPERATIONS: [DatabaseRequestType; 3] = [
    DatabaseRequestType::Read,
    DatabaseRequestType::Update,
    DatabaseRequestType::Delete,
];

fn is_scoped(permission: &str) -> bool {
    !SCOPE_EXEMPT_PERMISSIONS.contains(&permission)
        && !NOT_SCOPED.contains(&permission)
        && !OPERATIONAL_RESOURCE_WILDCARDS
            .iter()
            .any(|&(wildcard, _)| wildcard == permission)
}

/// A permission granting `op` on `table` that a scope applies to, and that `fits` takes.
fn scoped_permission(
    table: &PgTableDescriptor,
    op: DatabaseRequestType,
    fits: impl Fn(&str) -> bool,
) -> Option<&'static str> {
    RbacEngine::table_permissions(table, op)
        .iter()
        .copied()
        .find(|&permission| is_scoped(permission) && fits(permission))
}

/// Why `op` on `table` is not asked, if it isn't: Node's scope leaves it alone (an Owned grant
/// reaches every row, as in Node), every caller may (`CurrentUser`, `Public`), or no grant a
/// scope applies to lets it through.
fn not_asked(table: &PgTableDescriptor, op: DatabaseRequestType) -> Option<&'static str> {
    let permissions = RbacEngine::table_permissions(table, op);
    if !narrows_records(table, op) {
        Some("left alone by the scope")
    } else if permissions.iter().any(|p| NOT_SCOPED.contains(p)) {
        Some("open to every caller")
    } else if scoped_permission(table, op, |_| true).is_none() {
        Some("granted by no scoped permission")
    } else {
        None
    }
}

fn owned(permission: &str) -> UserPermission {
    UserPermission::allow(permission)
        .with_scope(PermissionScope::Owned)
        .with_team(TEAM, Some("Owners"))
}

fn caller(rows: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(CALLER, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.is_enterprise_edition = true;
    props.user_team_ids = vec![TEAM.to_string()];
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn record(id: &str, column: &str, value: Value) -> PgRow {
    let mut row = Map::new();
    row.insert("_id".to_string(), json!(id));
    row.insert("projectId".to_string(), json!(PROJECT));
    row.insert(column.to_string(), value);
    row
}

/// Who may write `key` of `table` at a create and at an update: a column, or the relation listing
/// a row's parents.
fn key_permissions(
    table: &PgTableDescriptor,
    key: &str,
) -> (&'static [&'static str], &'static [&'static str]) {
    let column = table.columns().iter().find(|column| column.name == key);
    if let Some(column) = column {
        return (column.create_permissions(), column.update_permissions());
    }
    let relations = table.relations();
    relations
        .iter()
        .find(|relation| relation.property_name == key)
        .map_or((&[], &[]), |relation| {
            (relation.create_permissions(), relation.update_permissions())
        })
}

/// The table holding the parents of each row of a model that names a list of them
/// (`OwnedThrough::is_list`).
fn list_of_parents(model: &OwnedThrough, table: &PgTableDescriptor) -> Option<&'static str> {
    let relations = table.relations();
    relations
        .iter()
        .find(|relation| model.is_list && relation.property_name == model.key)
        .and_then(|relation| relation.join_table)
}

/// The kind of record a row of `model` is read through, and what names it on the row.
fn read_through(model: &OwnedThrough, table: &PgTableDescriptor) -> Option<(String, String)> {
    let parent = parent_access_rule(table);
    let list = model.parents.first().filter(|_| model.is_list);
    parent
        .map(|rule| (rule.parent_table, rule.parent_fk_column))
        .or_else(|| list.map(|kind| ((*kind).to_string(), model.key.to_string())))
}

/// One model, set up: its rows under an owned parent, another parent, the project and none; and
/// the caller, holding every grant on it scoped to Owned on their team.
struct Case {
    model: &'static OwnedThrough,
    table: &'static PgTableDescriptor,
    service: PgService,
    props: InteractionProps,
    /// Whether the create grant given may write the key column.
    creates: bool,
    /// Whether the update grant given may write the key column.
    moves: bool,
    /// Whether the parent kind has owner tables to own a record by.
    is_ownable: bool,
    /// Whether the parent it is read through is read only as owned: every permission reading
    /// it grants on the model too.
    parent_read_as_owned: bool,
}

impl Case {
    fn new(model: &'static OwnedThrough) -> Result<Self, String> {
        let table = find_table(model.table_name).ok_or(model.table_name)?;
        let kind = model
            .parents
            .iter()
            .copied()
            .find(|parent| OwnerTableRegistry::get(parent).is_some());
        let parent = kind.or(model.parents.first().copied()).ok_or("parent")?;
        let exec = Arc::new(InMemoryPgExecutor::new());
        for id in [OWNED_PARENT, OTHER_PARENT] {
            exec.seed_row(parent, record(id, "_id", json!(id)));
        }
        if let Some(entry) = kind.and_then(OwnerTableRegistry::get) {
            let mut owner = record(OWNER_ROW, entry.fk_column, json!(OWNED_PARENT));
            owner.insert("teamId".to_string(), json!(TEAM));
            exec.seed_row(entry.owner_team_table, owner);
        }
        let key = model.key;
        // Models that are also parts of a second private-record kind (e.g. AlertEpisodeMember,
        // IncidentEpisodeMember, IncidentAlert) are narrowed by Node's privacy filters on both
        // parent keys, so each seeded row needs a live public companion parent on the other key.
        let other_parents: Vec<(&'static str, &'static str)> =
            record_privacy::private_record_columns(model.table_name)
                .into_iter()
                .filter(|col| !col.is_record && col.column != key)
                .map(|col| (col.kind.table, col.column))
                .collect();
        for &(other_table, _) in &other_parents {
            exec.seed_row(
                other_table,
                record(COMPANION_PARENT, "_id", json!(COMPANION_PARENT)),
            );
        }
        // The parent of each row, and - of a link - the one at its other end.
        let rows = [
            (UNDER_OWNED, Some(OWNED_PARENT), OTHER_PARENT),
            (UNDER_OTHER, Some(OTHER_PARENT), OTHER_PARENT),
            (UNDER_PROJECT, Some(PROJECT), OTHER_PARENT),
            (UNDER_NONE, None, OTHER_PARENT),
            (OWNED_AT_THE_OTHER_END, Some(OTHER_PARENT), OWNED_PARENT),
        ];
        let list = list_of_parents(model, table);
        for (id, parent_id, at_the_other_end) in rows {
            let mut row = record(id, key, json!(parent_id));
            if let Some(or_key) = model.or_key {
                row.insert(or_key.to_string(), json!(at_the_other_end));
            }
            if let Some(list) = list {
                row.remove(key);
                if let Some(parent_id) = parent_id {
                    let [row_id, parent_id] = [id, parent_id].map(Uuid::parse_str);
                    exec.seed_m2m(
                        list,
                        row_id.map_err(|error| error.to_string())?,
                        parent_id.map_err(|error| error.to_string())?,
                    );
                }
            }
            for &(_, other_col) in &other_parents {
                row.insert(other_col.to_string(), json!(COMPANION_PARENT));
            }
            exec.seed_row(model.table_name, row);
        }

        let (key_creators, key_updaters) = key_permissions(table, key);
        let create = scoped_permission(table, DatabaseRequestType::Create, |permission| {
            key_creators.contains(&permission)
        });
        let update = scoped_permission(table, DatabaseRequestType::Update, |permission| {
            key_updaters.contains(&permission)
        });
        let mut grants: Vec<UserPermission> = create.into_iter().chain(update).map(owned).collect();
        for op in OPERATIONS {
            grants.extend(scoped_permission(table, op, |_| true).map(owned));
        }
        // The parent it is read through, read across the project by a permission that grants
        // nothing on the model: the model's own grants alone narrow its rows. Where every
        // permission reading the parent grants on the model too, the parent is read only as
        // owned - by the same parents, on the same key.
        let mut parent_read_as_owned = false;
        // The ends of a link are read across the project too, so that what refuses a write naming
        // one is the scope.
        let ends = model.or_key.map(|_| (parent.to_string(), key.to_string()));
        if let Some((parent_table, parent_key)) = read_through(model, table).or(ends) {
            let read_by = find_table(&parent_table).ok_or("parent table")?;
            let models_own: BTreeSet<&str> = [DatabaseRequestType::Create]
                .into_iter()
                .chain(OPERATIONS)
                .flat_map(|op| RbacEngine::table_permissions(table, op).iter().copied())
                .collect();
            let reads_alone = |permission: &str| !models_own.contains(permission);
            // A change keeps to the listed parents the caller may change: all of them, too.
            if model.is_list {
                let changer = scoped_permission(read_by, DatabaseRequestType::Update, reads_alone);
                grants.extend(changer.map(UserPermission::allow));
            }
            match scoped_permission(read_by, DatabaseRequestType::Read, reads_alone) {
                Some(reader) => grants.push(UserPermission::allow(reader)),
                None if parent_table == parent && parent_key == key => {
                    let reader = scoped_permission(read_by, DatabaseRequestType::Read, |_| true)
                        .ok_or("no permission reads the parent")?;
                    grants.push(owned(reader));
                    parent_read_as_owned = true;
                }
                None => {
                    return Err(format!(
                        "{} is read through {parent_table}, which no permission reads alone",
                        model.table_name
                    ))
                }
            }
        }
        Ok(Self {
            model,
            table,
            service: PgService::new(exec, PgServiceConfig::default()),
            props: caller(grants),
            creates: create.is_some(),
            moves: update.is_some(),
            is_ownable: kind.is_some(),
            parent_read_as_owned,
        })
    }

    /// The rows the caller's grants may reach: under the owned parent, the team's owner row of
    /// it on an owner table, and those the model keeps for the project - naming the project
    /// itself, or no record.
    fn reachable(&self) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        if self.is_ownable {
            ids.insert(UNDER_OWNED.to_string());
        }
        let is_owner_team_table = self.model.parents.iter().any(|parent| {
            OwnerTableRegistry::get(parent)
                .is_some_and(|entry| entry.owner_team_table == self.model.table_name)
        });
        if is_owner_team_table {
            ids.insert(OWNER_ROW.to_string());
        }
        if self.model.includes_project_scope {
            ids.insert(UNDER_PROJECT.to_string());
        }
        if self.model.includes_unattributed {
            ids.insert(UNDER_NONE.to_string());
        }
        if self.model.or_key.is_some() {
            ids.insert(OWNED_AT_THE_OTHER_END.to_string());
        }
        ids
    }

    /// The rows `op` reaches: a read's, or the ones an update or a delete would write.
    async fn reached(&self, op: DatabaseRequestType) -> Result<BTreeSet<String>, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let (table, props) = (self.table, &self.props);
        let rows = match op {
            DatabaseRequestType::Update => {
                let mut update_by = UpdateBy::new(Map::new(), Map::new(), props.clone());
                self.service
                    .find_rows_and_hold_update_to_them(table, &mut update_by, &select)
                    .await?
            }
            DatabaseRequestType::Delete => {
                let mut delete_by = DeleteBy::new(Map::new(), props.clone());
                self.service
                    .find_rows_and_hold_delete_to_them(table, &mut delete_by, &select)
                    .await?
            }
            _ => {
                let found = self.service.find_by(
                    table,
                    Map::new(),
                    Some(&select),
                    None,
                    0,
                    100,
                    props,
                    false,
                );
                found.await?.rows
            }
        };
        Ok(rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(Value::as_str))
            .map(str::to_lowercase)
            .collect())
    }

    fn naming(&self, parent: &str) -> PgRow {
        let named = if self.model.is_list {
            json!([{ "_id": parent }])
        } else {
            json!(parent)
        };
        Map::from_iter([(self.model.key.to_string(), named)])
    }

    /// Whether the caller reads `parent`, the record a row is read through, or - of a model read
    /// through none - the one it takes its owners from, as a write naming it weighs it.
    async fn reads_parent(&self, parent: &str) -> Result<bool, DbError> {
        let parents = match read_through(self.model, self.table) {
            Some((parent_table, _)) => match find_table(&parent_table) {
                Some(parents) => parents,
                None => return Ok(true),
            },
            // A model read through no other names its parent as a write names any record: one
            // its caller may read - unless they hold no read of the parents at all, which holds
            // them to the project alone (Node's `RelationListPermission`).
            None => {
                let key = Some(self.model.key);
                let Some(named) = named_relations(self.table)
                    .iter()
                    .find(|relation| relation.id_column == key)
                else {
                    return Ok(true);
                };
                let read = DatabaseRequestType::Read;
                let held = RbacEngine::held_permissions_for(&self.props, Some(PROJECT));
                let readers = RbacEngine::table_permissions(named.listed, read);
                if !held.is_granted_any(readers, operational_wildcard_for(named.listed, read)) {
                    return Ok(true);
                }
                named.listed
            }
        };
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(parent));
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let found = self
            .service
            .find_by(
                parents,
                query,
                Some(&select),
                None,
                0,
                1,
                &self.props,
                false,
            )
            .await?;
        Ok(!found.rows.is_empty())
    }

    /// Of a link, what names `parent` as its other end.
    fn naming_the_other_end(&self, parent: &str) -> Option<PgRow> {
        let or_key = self.model.or_key?;
        Some(Map::from_iter([(or_key.to_string(), json!(parent))]))
    }

    async fn create(&self, data: PgRow) -> Result<(), DbError> {
        let created = self
            .service
            .create(self.table, data, &self.props, Vec::new());
        created.await.map(|_| ())
    }

    /// A create of a row under `parent`.
    async fn create_under(&self, parent: &str) -> Result<(), DbError> {
        self.create(self.naming(parent)).await
    }

    async fn change(&self, row: &str, data: PgRow) -> Result<u64, Box<dyn std::error::Error>> {
        let id = Uuid::parse_str(row)?;
        let changed = self
            .service
            .update_one_by_id(self.table, id, data, None, &self.props);
        Ok(changed.await?)
    }

    /// A move of the row under the owned parent to `parent`.
    async fn move_to(&self, parent: &str) -> Result<u64, Box<dyn std::error::Error>> {
        self.change(UNDER_OWNED, self.naming(parent)).await
    }
}

/// The message of a refusal, or what came back instead.
fn refusal<T: std::fmt::Debug>(model: &str, result: Result<T, DbError>) -> Result<String, String> {
    match result {
        Err(DbError::NotAuthorized(message)) => Ok(message),
        other => Err(format!("{model}: {other:?}")),
    }
}

#[tokio::test]
async fn an_owned_grant_reaches_only_the_rows_of_owned_parents_on_every_model_owned_through_another(
) -> TestResult {
    let mut asked_models = BTreeSet::new();
    let mut parents_read_as_owned = Vec::new();
    let mut moved = Vec::new();
    let mut created_by_every_caller = Vec::new();
    let mut links = Vec::new();
    for model in OWNED_THROUGH {
        let case = Case::new(model)?;
        let name = model.table_name;
        for op in OPERATIONS {
            if not_asked(case.table, op).is_some() {
                continue;
            }
            let reached = case.reached(op).await?;
            assert_eq!(
                reached,
                case.reachable(),
                "{op:?} of {name} by Owned grants"
            );
            assert!(!reached.contains(UNDER_OTHER), "{op:?} of {name}");
            asked_models.insert(name);
        }

        let created_by_anyone =
            RbacEngine::table_permissions(case.table, DatabaseRequestType::Create)
                .iter()
                .any(|permission| matches!(*permission, "Public" | "CurrentUser"));
        if case.creates && narrows_records(case.table, DatabaseRequestType::Create) {
            if created_by_anyone {
                case.create_under(OTHER_PARENT).await?;
                created_by_every_caller.push(name);
            } else {
                let refused = case.create_under(OTHER_PARENT).await;
                if case.reads_parent(OTHER_PARENT).await? {
                    let message = refusal(name, refused)?;
                    assert!(
                        message.ends_with(" you or your teams own."),
                        "{name}: {message}"
                    );
                } else {
                    // A parent the caller may not read - one they read only as owned, and nobody
                    // of theirs owns - is refused as one that does not exist, before the
                    // create's own scope is asked (Node's `CreatePermission.checkParentIds`).
                    assert!(
                        matches!(&refused, Err(DbError::BadData(message))
                            if message.contains("references records that are not in this project")),
                        "{name}: {refused:?}"
                    );
                }
                if case.is_ownable {
                    case.create_under(OWNED_PARENT).await?;
                } else {
                    refusal(name, case.create_under(OWNED_PARENT).await)?;
                }
                if model.includes_project_scope {
                    case.create_under(PROJECT).await?;
                }
                // Either end of a link may be the owned one.
                if let Some(other_end) = case.naming_the_other_end(OWNED_PARENT) {
                    let mut link = case.naming(OTHER_PARENT);
                    link.extend(other_end);
                    case.create(link).await?;
                    links.push(name);
                }
            }
            asked_models.insert(name);
        }

        let changes_key = not_asked(case.table, DatabaseRequestType::Update).is_none();
        if case.moves && changes_key && case.is_ownable {
            let message = match case.move_to(OTHER_PARENT).await {
                Err(error) => error.to_string(),
                Ok(count) => return Err(format!("{name}: moved {count}").into()),
            };
            // A parent named as a write names any record, which the caller may not read, is
            // refused as one that does not exist before the update's own scope is asked.
            let is_named_unread = parent_access_rule(case.table).is_none()
                && !case.reads_parent(OTHER_PARENT).await?;
            let refusal = if is_named_unread {
                "references records that are not in this project"
            } else {
                "only to keep them under the"
            };
            assert!(message.contains(refusal), "{name}: {message}");
            // A link that stays on an owned end changes its other one, and never loses the last.
            if let Some(other_end) = case.naming_the_other_end(OTHER_PARENT) {
                let changed = case.change(UNDER_OWNED, other_end.clone()).await?;
                assert_eq!(changed, 1, "{name}");
                let lost = case.change(OWNED_AT_THE_OTHER_END, other_end).await;
                let message = lost.err().map(|error| error.to_string());
                assert!(message.is_some_and(|told| told.contains(refusal)), "{name}");
            }
            assert_eq!(case.move_to(OWNED_PARENT).await?, 1, "{name}");
            moved.push(name);
        }
        if case.parent_read_as_owned {
            parents_read_as_owned.push(name);
        }
    }

    // Every model is asked something but those no grant of a project's can be scoped on.
    let never: Vec<&str> = OWNED_THROUGH
        .iter()
        .map(|model| model.table_name)
        .filter(|name| !asked_models.contains(name))
        .collect();
    assert_eq!(never, GRANTED_TO_NO_ROLE);
    for name in GRANTED_TO_NO_ROLE {
        let table = find_table(name).ok_or(*name)?;
        for op in OPERATIONS {
            assert!(not_asked(table, op).is_some(), "{op:?} of {name}");
        }
    }
    assert_eq!(
        parents_read_as_owned,
        [
            "DataAssetUsage",
            "DataCheck",
            "DataPipelineRun",
            "WorkflowVersion",
            "TeamOwnerTeam",
            "TeamOwnerUser",
            "OnCallDutyPolicyScheduleCalendarFeed",
            "WorkspaceUserGroup",
            "MonitorTest",
            "HostLogSession",
            "DatabaseServerEndpoint",
        ]
    );
    assert!(moved.contains(&"MetricPipelineRule"), "{moved:?}");
    assert!(
        created_by_every_caller.is_empty(),
        "no owned-through model should allow Public BaseAPI create: {created_by_every_caller:?}"
    );
    assert_eq!(links, ["NetworkDeviceLink", "NetworkSiteLink"]);
    Ok(())
}
