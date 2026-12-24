//! Hooks for `TelemetryException` (Node's `TelemetryExceptionService`).
//!
//! - Hides merged and former-fingerprint exceptions on reads and counts unless the query
//!   explicitly filters by `_id`, `id`, `mergedIntoTelemetryExceptionId`, or
//!   `formerFingerprintOfTelemetryExceptionId`. One that names fingerprints also finds the
//!   exceptions that rows with them were merged into.
//! - An exception has one owner: a write that gives it to a person takes it from its team, and
//!   the other way round.
//! - Resolving and archiving say who did it and when. A resolve waits for a release only when it
//!   names the one it was resolved after.
//! - Each change of these is an entry of the exception's activity ([`entries`]); the people that an
//!   `Assigned` one names are told by `ou_workers`.
//! - Bumps the Valkey `telemetry-exception-group-fingerprints-generation` generation token when
//!   `isResolved`, `isArchived`, or `mergedIntoTelemetryExceptionId` change, and on delete.

use crate::cache_generations::{bump_cache_generations, DEFAULT_GENERATION_TTL};
use crate::deps::HookCache;
use crate::js;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::relation_id;
use ou_db_pg::{
    CarryForward, DbError, DeleteBy, FindBy, HookContext, InteractionProps, ModelHooks, OnDelete,
    OnFind, OnUpdate, PgRow, UpdateBy,
};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

/// Valkey cache generation namespace bumped on exception group/status mutations.
pub const GROUP_FINGERPRINTS_GENERATION_NAMESPACE: &str =
    "telemetry-exception-group-fingerprints-generation";

/// Model hooks for `TelemetryException`.
#[derive(Clone, Default)]
pub struct TelemetryExceptionHooks {
    cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for TelemetryExceptionHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryExceptionHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl TelemetryExceptionHooks {
    /// Creates `TelemetryExceptionHooks` with an optional Valkey `cache`.
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self { cache }
    }

    async fn bump_projects(&self, project_ids: impl IntoIterator<Item = String>) {
        let Some(cache) = self.cache.as_deref() else {
            return;
        };
        let normalized: Vec<String> = project_ids
            .into_iter()
            .map(|id| id.trim().to_ascii_lowercase())
            .filter(|id| !id.is_empty())
            .collect();
        bump_cache_generations(
            cache,
            GROUP_FINGERPRINTS_GENERATION_NAMESPACE,
            normalized,
            DEFAULT_GENERATION_TTL,
        )
        .await;
    }
}

/// Who an exception is assigned to: a person or a team, never both.
const PERSON: &str = "assignToUserId";
const TEAM: &str = "assignToTeamId";
const OWNERS: [(&[&str], &str); 2] = [
    (&[PERSON, "assignToUser"], "Assigned User"),
    (&[TEAM, "assignToTeam"], "Assigned Team"),
];
/// The release that an exception was resolved after, while it waits for another.
const RELEASE: &str = "resolvedInReleaseAfter";
/// What an exception's activity records the changes of.
const RECORDED: [&str; 5] = ["isResolved", "isArchived", RELEASE, PERSON, TEAM];
/// What takes an exception out of the lists that are counted by fingerprint, or puts it back.
const COUNTED: [&str; 3] = ["isResolved", "isArchived", "mergedIntoTelemetryExceptionId"];

/// What of an exception its activity is about.
struct Triage {
    is_resolved: bool,
    release: Option<String>,
    is_archived: bool,
    person: Option<String>,
    team: Option<String>,
}

impl Triage {
    fn of(row: &PgRow) -> Self {
        let is_on = |column: &str| row.get(column) == Some(&Value::Bool(true));
        let id = |column: &str| opt_trimmed_str(row, column).map(|id| id.to_lowercase());
        Self {
            is_resolved: is_on("isResolved"),
            release: opt_trimmed_str(row, RELEASE),
            is_archived: is_on("isArchived"),
            person: id(PERSON),
            team: id(TEAM),
        }
    }
}

/// An entry of an exception's activity: what happened, and whom or which release it names.
#[derive(Default)]
struct Entry {
    kind: &'static str,
    person: Option<String>,
    team: Option<String>,
    release: Option<String>,
}

/// The entries of a write of `written` to the exception that was `before`, in the order that a
/// person reads them. What it leaves as it was has none.
fn entries(before: &PgRow, written: &PgRow) -> Vec<Entry> {
    let mut after = before.clone();
    after.extend(written.clone());
    let (was, is, named) = (Triage::of(before), Triage::of(&after), Triage::of(written));
    let mut entries = Vec::new();

    if is.is_resolved && (!was.is_resolved || is.release != was.release) {
        entries.push(Entry {
            kind: match is.release {
                Some(_) => "ResolvedInNextRelease",
                None => "Resolved",
            },
            release: is.release,
            ..Entry::default()
        });
    } else if was.is_resolved && !is.is_resolved {
        // OneUptime says when it came back, as it sees that a fix did not hold.
        let came_back = written.get("regressedAt").is_some_and(|at| !at.is_null());
        entries.push(Entry {
            kind: if came_back { "Regressed" } else { "Reopened" },
            ..Entry::default()
        });
    }

    if is.is_archived != was.is_archived {
        entries.push(Entry {
            kind: if is.is_archived {
                "Archived"
            } else {
                "Unarchived"
            },
            ..Entry::default()
        });
    }

    let (new_person, new_team) = (is.person != was.person, is.team != was.team);
    if new_person || new_team {
        entries.push(match (named.person, named.team) {
            (None, None) => Entry {
                kind: "Unassigned",
                person: was.person.filter(|_| new_person),
                team: was.team.filter(|_| new_team),
                ..Entry::default()
            },
            // Of the two that one write names, whoever has it already is not given it again.
            (Some(person), Some(team)) => Entry {
                kind: "Assigned",
                person: new_person.then_some(person),
                team: new_team.then_some(team),
                ..Entry::default()
            },
            (person, team) => Entry {
                kind: "Assigned",
                person,
                team,
                ..Entry::default()
            },
        });
    }
    entries
}

fn should_hide_merged(query: &Map<String, Value>) -> bool {
    !query.contains_key("_id")
        && !query.contains_key("id")
        && !query.contains_key("mergedIntoTelemetryExceptionId")
        && !query.contains_key("formerFingerprintOfTelemetryExceptionId")
}

fn apply_hide_merged(query: &mut Map<String, Value>) {
    if should_hide_merged(query) {
        query.insert(
            "mergedIntoTelemetryExceptionId".to_string(),
            json!({ "_type": "IsNull" }),
        );
        query.insert(
            "formerFingerprintOfTelemetryExceptionId".to_string(),
            json!({ "_type": "IsNull" }),
        );
    }
}

/// The fingerprints `query` names exceptions by.
fn named_fingerprints(query: &Map<String, Value>) -> Vec<String> {
    let named = match query.get("fingerprint") {
        Some(Value::Object(operator))
            if matches!(
                operator.get("_type").and_then(Value::as_str),
                Some("Includes" | "EqualTo")
            ) =>
        {
            operator.get("value")
        }
        named => named,
    };
    let named = match named {
        Some(Value::Array(several)) => several.as_slice(),
        Some(one) => std::slice::from_ref(one),
        None => &[],
    };
    named
        .iter()
        .filter_map(Value::as_str)
        .filter(|fingerprint| !fingerprint.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// The fingerprints of the exceptions that rows with `fingerprints` were merged into, a row that
/// keeps an exception's former fingerprint included: in `project_id`, or in each row's own
/// project when the read is of several.
async fn fingerprints_merged_into(
    pool: &PgPool,
    project_id: Option<Uuid>,
    fingerprints: &[String],
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT DISTINCT kept."fingerprint"
           FROM "TelemetryException" merged
           JOIN "TelemetryException" kept
             ON kept."_id" = merged."mergedIntoTelemetryExceptionId"
            AND kept."projectId" = merged."projectId"
            AND kept."deletedAt" IS NULL
           WHERE merged."fingerprint" = ANY($1)
             AND merged."mergedIntoTelemetryExceptionId" IS NOT NULL
             AND merged."deletedAt" IS NULL
             AND ($2::uuid IS NULL OR merged."projectId" = $2)
             AND kept."fingerprint" <> ''"#,
    )
    .bind(fingerprints)
    .bind(project_id)
    .fetch_all(pool)
    .await
}

/// Lets a read that names fingerprints also find the exceptions that rows with them were merged
/// into (Node's `withMergedFingerprintAliases`). The occurrences of a merged exception keep its
/// fingerprint, so a list looked up by the occurrences that match a filter would otherwise find
/// the merged row alone, which every list leaves out. Read as what the data means: who may see
/// the exceptions is decided after, as for every read. When it cannot be read, the list is
/// answered as asked.
async fn find_what_these_were_merged_into(
    ctx: HookContext<'_>,
    query: &mut Map<String, Value>,
    props: &InteractionProps,
) {
    let mut fingerprints = named_fingerprints(query);
    if fingerprints.is_empty() || !should_hide_merged(query) {
        return;
    }
    let Some(pool) = ctx.service.primary_pool() else {
        return;
    };
    let project_id = query
        .get("projectId")
        .and_then(Value::as_str)
        .or(props.tenant_id.as_deref())
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
        .filter(|_| !props.is_multi_tenant_request);
    match fingerprints_merged_into(pool, project_id, &fingerprints).await {
        Ok(merged_into) => {
            for fingerprint in merged_into {
                if !fingerprints.contains(&fingerprint) {
                    fingerprints.push(fingerprint);
                }
            }
            query.insert(
                "fingerprint".to_string(),
                json!({ "_type": "Includes", "value": fingerprints }),
            );
        }
        Err(error) => tracing::error!(
            %error,
            "Could not read the merged exceptions of a list by fingerprints; it is read without them"
        ),
    }
}

fn opt_trimmed_str(row: &PgRow, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(js::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Adds `entry` to the activity of an exception. A change stands also when it could not be added.
async fn record(
    ctx: HookContext<'_>,
    (project, exception): (&str, &str),
    entry: Entry,
    props: &InteractionProps,
) {
    let Some(activity) = find_pg_table("TelemetryExceptionActivity") else {
        return;
    };
    let kind = entry.kind;
    let who = |name: &Option<String>| {
        let name = name.as_deref().map(js::trim);
        name.filter(|name| !name.is_empty()).map(str::to_string)
    };
    let mut row = PgRow::from_iter([
        ("projectId".to_string(), json!(project)),
        ("telemetryExceptionId".to_string(), json!(exception)),
        ("activityType".to_string(), json!(kind)),
        // Whom it was given to is told by a job.
        ("isAssigneeNotified".to_string(), json!(kind != "Assigned")),
    ]);
    for (column, value) in [
        ("userId", who(&props.user_id)),
        ("apiKeyName", who(&props.api_key_name)),
        ("assigneeUserId", entry.person),
        ("assigneeTeamId", entry.team),
        ("release", entry.release),
    ] {
        if let Some(value) = value {
            row.insert(column.to_string(), Value::String(value));
        }
    }
    let root = InteractionProps::root_no_hooks();
    if let Err(error) = ctx.service.create(activity, row, &root, vec![]).await {
        tracing::warn!(exception, kind, %error, "An entry of an exception's activity was not kept.");
    }
}

#[async_trait]
impl ModelHooks for TelemetryExceptionHooks {
    /// A count, and a count by group, counts what this finds.
    async fn on_before_find(
        &self,
        ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        find_what_these_were_merged_into(ctx, &mut find_by.query, &find_by.props).await;
        apply_hide_merged(&mut find_by.query);
        Ok(OnFind::new(find_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        relation_id::hold_to_one_owner(&mut update_by.data, OWNERS)?;
        if !RECORDED
            .iter()
            .chain(&COUNTED)
            .any(|column| update_by.data.contains_key(*column))
        {
            return Ok(OnUpdate::new(update_by));
        }
        let read = ["_id", "projectId"].iter().chain(&RECORDED);
        let select: Map<String, Value> = read
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        let before = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(before),
        ))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let UpdateBy { data, props, .. } = update_by;
        let now = json!(Utc::now().to_rfc3339());
        let person = props.user_id.as_deref().map(js::trim);
        let person = json!(person.filter(|person| !person.is_empty()));
        for (switch, at, by) in [
            (
                "isResolved",
                "markedAsResolvedAt",
                "markedAsResolvedByUserId",
            ),
            (
                "isArchived",
                "markedAsArchivedAt",
                "markedAsArchivedByUserId",
            ),
        ] {
            match data.get(switch).and_then(Value::as_bool) {
                Some(true) => {
                    data.entry(at).or_insert_with(|| now.clone());
                    data.entry(by).or_insert_with(|| person.clone());
                }
                Some(false) => {
                    data.insert(at.to_string(), Value::Null);
                    data.insert(by.to_string(), Value::Null);
                }
                None => {}
            }
        }

        match data.get("isResolved").and_then(Value::as_bool) {
            // It waits for no release that an earlier resolve named.
            Some(true) => {
                data.insert("regressedAt".to_string(), Value::Null);
                data.entry(RELEASE).or_insert(Value::Null);
            }
            Some(false) => {
                data.insert(RELEASE.to_string(), Value::Null);
            }
            None => {}
        }
        if let Some(Value::String(release)) = data.get(RELEASE) {
            let release = Some(js::trim(release)).filter(|release| !release.is_empty());
            let release = json!(release);
            data.insert(RELEASE.to_string(), release);
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(before) = on_update.carry_forward.get::<Vec<PgRow>>() else {
            return Ok(());
        };
        let UpdateBy { data, props, .. } = &on_update.update_by;
        let is_counted_anew = COUNTED.iter().any(|column| data.contains_key(*column));
        let updated: BTreeSet<String> = updated_ids.iter().map(Uuid::to_string).collect();
        let mut projects = BTreeSet::new();
        for row in before {
            let id = |column: &str| row.get(column).and_then(Value::as_str);
            let (Some(exception), Some(project)) = (id("_id"), id("projectId")) else {
                continue;
            };
            if !updated.contains(&exception.to_lowercase()) {
                continue;
            }
            if is_counted_anew {
                projects.insert(project.to_string());
            }
            for entry in entries(row, data) {
                record(ctx, (project, exception), entry, props).await;
            }
        }
        if !projects.is_empty() {
            self.bump_projects(projects).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let pids: Vec<String> = rows
            .iter()
            .filter_map(|row| {
                row.get("projectId")
                    .and_then(Value::as_str)
                    .map(String::from)
            })
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(pids),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(pids) = on_delete.carry_forward.get::<Vec<String>>() {
            self.bump_projects(pids.iter().cloned()).await;
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(pids) = on_delete.carry_forward.get::<Vec<String>>() {
            self.bump_projects(pids.iter().cloned()).await;
        }
        Ok(())
    }
}
