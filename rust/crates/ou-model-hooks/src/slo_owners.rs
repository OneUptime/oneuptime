//! Hooks for `ServiceLevelObjectiveOwnerUser` and `ServiceLevelObjectiveOwnerTeam` (Node's
//! `ServiceLevelObjectiveOwnerUserService` and `ServiceLevelObjectiveOwnerTeamService`).
//!
//! Owners are who hears of an SLO: they are emailed its name, its project and its link when they
//! are added, a burn rate rule adds them to its alerts and incidents (owners are read by the
//! SLO's id alone), and the SLO's feed names them. So an owner row is checked on create against
//! its project: the SLO must be one of the project's, a user a member of the project (an invited
//! one counts, as the owner picker offers them), and a team one of the project's - each read
//! pinned to the project, so another project's record is never read, and each refusal echoes
//! only the ids it was sent. Both are create-only columns, so a create is the one write to check.
//!
//! And who was added and who was removed - and by whom - is part of the SLO's history: the feed
//! says it, the names placed as text. A feed item that cannot be written is logged, never
//! thrown: the owner row was written or deleted already.

use crate::feed::{
    create_feed_item, record_markdown_link, team_name, user_markdown, FeedItem, FeedTable,
    GRAY_500, RED_500,
};
use crate::owner_feeds::{OWNER_TEAM_EMOJI, OWNER_USER_EMOJI};
use crate::service_references::check_slos;
use crate::DashboardUrl;
use async_trait::async_trait;
use ou_db_pg::query::validate_uuid;
use ou_db_pg::{
    resolve_reference_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, PgRow, PgService,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// An SLO's feed (`ServiceLevelObjectiveFeed`).
pub const SLO_FEED: FeedTable = FeedTable {
    table: "ServiceLevelObjectiveFeed",
    record_column: "serviceLevelObjectiveId",
    event_type_column: "serviceLevelObjectiveFeedEventType",
};

/// Which of an SLO's owners a table holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SloOwnerKind {
    /// People (`ServiceLevelObjectiveOwnerUser`).
    User,
    /// Teams (`ServiceLevelObjectiveOwnerTeam`).
    Team,
}

impl SloOwnerKind {
    /// The owner table.
    pub const fn table(self) -> &'static str {
        match self {
            Self::User => "ServiceLevelObjectiveOwnerUser",
            Self::Team => "ServiceLevelObjectiveOwnerTeam",
        }
    }

    /// How a refusal names a row of the table (`SLO_OWNER_USER_SUBJECT`, `SLO_OWNER_TEAM_SUBJECT`).
    const fn subject(self) -> &'static str {
        match self {
            Self::User => "SLO owner user",
            Self::Team => "SLO owner team",
        }
    }

    /// The column naming the owner, and the relation writing the same column.
    const fn owner_keys(self) -> [&'static str; 2] {
        match self {
            Self::User => ["userId", "user"],
            Self::Team => ["teamId", "team"],
        }
    }
}

/// The two kinds of owner table, for the registry.
pub const SLO_OWNER_TABLES: [SloOwnerKind; 2] = [SloOwnerKind::User, SloOwnerKind::Team];

/// The ids the values name, each once, in the order and case they were sent
/// (`SloRecordReferenceValidator.getReferencedIds`).
fn referenced_ids(values: &[Option<&Value>]) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .iter()
        .flatten()
        .flat_map(|value| match value {
            Value::Array(entries) => entries.iter().collect::<Vec<_>>(),
            Value::Null => Vec::new(),
            other => vec![*other],
        })
        .filter_map(resolve_reference_id)
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty() && seen.insert(id.to_ascii_lowercase()))
        .collect()
}

/// `"<id>", "<id>"`, as a refusal echoes the ids it was sent.
fn describe_ids(ids: &[String]) -> String {
    ids.iter()
        .map(|id| format!("\"{id}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The ids of `ids` a lookup pinned to the project did not find
/// (`SloOwnerReferenceValidator.getUnmatchedIds`): a malformed id is not looked up, and gets the
/// same answer as one of another project.
async fn unmatched_ids(
    service: &PgService,
    ids: &[String],
    table_name: &str,
    id_column: &str,
    project: &str,
) -> Result<Vec<String>, DbError> {
    let lookup: Vec<&String> = ids.iter().filter(|id| validate_uuid(id).is_ok()).collect();
    let mut found: HashSet<String> = HashSet::new();
    if !lookup.is_empty() {
        let table = ou_db_pg::find_table(table_name)
            .ok_or_else(|| DbError::Database(format!("No table is named {table_name}.")))?;
        let query = Map::from_iter([
            (
                id_column.to_string(),
                json!({ "_type": "Includes", "value": lookup }),
            ),
            // Pinned: another project's record is never read.
            ("projectId".to_string(), json!(project)),
        ]);
        let select = Map::from_iter([(id_column.to_string(), Value::Bool(true))]);
        let rows = service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                LIMIT_PER_PROJECT,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows;
        found.extend(
            rows.iter()
                .filter_map(|row| row.get(id_column).and_then(Value::as_str))
                .map(str::to_ascii_lowercase),
        );
    }
    Ok(ids
        .iter()
        .filter(|id| !found.contains(&id.trim().to_ascii_lowercase()))
        .cloned()
        .collect())
}

/// `SloOwnerReferenceValidator.validateUsersAreProjectMembers`: every user named is a member of
/// the project - invited or joined - read pinned to it.
async fn check_users_are_members(
    service: &PgService,
    project: &str,
    subject: &str,
    ids: &[String],
) -> Result<(), DbError> {
    if ids.is_empty() {
        return Ok(());
    }
    let others = unmatched_ids(service, ids, "TeamMember", "userId", project).await?;
    match others.len() {
        0 => Ok(()),
        1 => Err(DbError::BadData(format!(
            "This {subject} names a user who is not a member of this project: {}. Please pick a user from this project and try again.",
            describe_ids(&others)
        ))),
        _ => Err(DbError::BadData(format!(
            "This {subject} names users who are not members of this project: {}. Please pick users from this project and try again.",
            describe_ids(&others)
        ))),
    }
}

/// `SloOwnerReferenceValidator.validateTeamsBelongToProject`: every team named is one of the
/// project's, read pinned to it.
async fn check_teams_are_the_projects(
    service: &PgService,
    project: &str,
    subject: &str,
    ids: &[String],
) -> Result<(), DbError> {
    if ids.is_empty() {
        return Ok(());
    }
    let unknown = unmatched_ids(service, ids, "Team", "_id", project).await?;
    match unknown.len() {
        0 => Ok(()),
        1 => Err(DbError::BadData(format!(
            "This {subject} references a team that does not exist in this project: {}. Please pick a team from this project and try again.",
            describe_ids(&unknown)
        ))),
        _ => Err(DbError::BadData(format!(
            "This {subject} references teams that do not exist in this project: {}. Please pick teams from this project and try again.",
            describe_ids(&unknown)
        ))),
    }
}

/// `ServiceLevelObjectiveService.getSloMarkdownLink`: `[SLO <name>](<its page>)`, its name read
/// pinned to the project - `[SLO](<its page>)` for an SLO with none, or another project's.
pub(crate) async fn slo_markdown_link(
    service: &PgService,
    dashboard_url: &DashboardUrl,
    project_id: &str,
    slo_id: &str,
) -> Result<MarkdownText, DbError> {
    let table = ou_db_pg::find_table("ServiceLevelObjective")
        .ok_or_else(|| DbError::Database("No table is named ServiceLevelObjective.".to_string()))?;
    let query = Map::from_iter([
        ("_id".to_string(), json!(slo_id)),
        ("projectId".to_string(), json!(project_id)),
    ]);
    let select = Map::from_iter([("name".to_string(), Value::Bool(true))]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let name = found
        .rows
        .first()
        .and_then(|slo| slo.get("name"))
        .and_then(Value::as_str)
        .map(crate::js::trim)
        .unwrap_or_default()
        .to_string();
    let link = dashboard_url.add_route(&format!("/{project_id}/slos/{slo_id}"));
    Ok(if name.is_empty() {
        FeedMarkdown::template(&["[SLO](", ")"], &[MarkdownArg::Text(&link)])
    } else {
        record_markdown_link("SLO", &name, &link)
    })
}

/// The hooks of an SLO's owner table.
#[derive(Debug, Clone)]
pub struct SloOwnerHooks {
    kind: SloOwnerKind,
    dashboard_url: DashboardUrl,
}

impl SloOwnerHooks {
    /// The hooks of `kind`'s table, linking the feed to the dashboard at `dashboard_url`.
    pub fn new(kind: SloOwnerKind, dashboard_url: DashboardUrl) -> Self {
        Self {
            kind,
            dashboard_url,
        }
    }

    /// What the feed item about the owner `row` says: added or removed, by `user_id`. `None` for
    /// an owner there is no name for (a user or team that is gone), so no half-empty item is
    /// posted.
    async fn feed_item(
        &self,
        service: &PgService,
        row: &PgRow,
        added: bool,
        user_id: Option<String>,
    ) -> Result<Option<FeedItem>, DbError> {
        let id = |column: &str| row.get(column).and_then(ou_db_pg::relation_id::read);
        let (Some(slo_id), Some(project_id), Some(owner_id)) = (
            id("serviceLevelObjectiveId"),
            id("projectId"),
            id(self.kind.owner_keys()[0]),
        ) else {
            return Ok(None);
        };
        let slo = slo_markdown_link(service, &self.dashboard_url, &project_id, &slo_id).await?;
        let (event_type, color, said) = match self.kind {
            SloOwnerKind::User => {
                let owner =
                    user_markdown(service, &self.dashboard_url, &owner_id, Some(&project_id))
                        .await?;
                if owner.is_empty() {
                    return Ok(None);
                }
                let (event_type, color, verb) = if added {
                    ("OwnerUserAdded", GRAY_500, "Added")
                } else {
                    ("OwnerUserRemoved", RED_500, "Removed")
                };
                let opening = format!("{OWNER_USER_EMOJI} {verb} **");
                let said = FeedMarkdown::template(
                    &[opening.as_str(), "** as an owner of ", "."],
                    &[MarkdownArg::Markdown(&owner), MarkdownArg::Markdown(&slo)],
                );
                (event_type, color, said)
            }
            SloOwnerKind::Team => {
                let Some(name) = team_name(service, &owner_id)
                    .await?
                    .map(|name| crate::js::trim(&name).to_string())
                    .filter(|name| !name.is_empty())
                else {
                    return Ok(None);
                };
                let (event_type, color, verb) = if added {
                    ("OwnerTeamAdded", GRAY_500, "Added")
                } else {
                    ("OwnerTeamRemoved", RED_500, "Removed")
                };
                let opening = format!("{OWNER_TEAM_EMOJI} {verb} team **");
                let said = FeedMarkdown::template(
                    &[opening.as_str(), "** as an owner of ", "."],
                    &[MarkdownArg::Text(&name), MarkdownArg::Markdown(&slo)],
                );
                (event_type, color, said)
            }
        };
        Ok(Some(FeedItem {
            record_id: slo_id,
            project_id,
            event_type: event_type.to_string(),
            feed_info_in_markdown: said.to_string(),
            display_color: Some(color.to_string()),
            user_id,
            ..FeedItem::default()
        }))
    }

    /// Posts the feed item about the owner `row`; a failure is logged, never thrown.
    async fn post(&self, service: &PgService, row: &PgRow, added: bool, user_id: Option<String>) {
        let slo = row
            .get("serviceLevelObjectiveId")
            .and_then(ou_db_pg::relation_id::read)
            .unwrap_or_default();
        match self.feed_item(service, row, added, user_id).await {
            Ok(Some(item)) => {
                create_feed_item(service, SLO_FEED, item).await;
            }
            Ok(None) => {}
            Err(error) => {
                let what = match (self.kind, added) {
                    (SloOwnerKind::User, true) => "owner-added",
                    (SloOwnerKind::User, false) => "owner-removed",
                    (SloOwnerKind::Team, true) => "owner-team-added",
                    (SloOwnerKind::Team, false) => "owner-team-removed",
                };
                tracing::error!("Error writing the {what} feed item for SLO {slo}: {error}");
            }
        }
    }
}

/// The owner rows a delete removes, read before it (`findRowsAndHoldDeleteToThem`).
struct OwnersToDelete(Vec<PgRow>);

#[async_trait]
impl ModelHooks for SloOwnerHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // A root write with no tenant is checked against the row's own project.
        let project = create_by.props.normalized_tenant_id().or_else(|| {
            create_by
                .data
                .get("projectId")
                .and_then(ou_db_pg::relation_id::read)
        });
        let data = &create_by.data;
        let subject = self.kind.subject();
        let slo_values: Vec<Value> = ["serviceLevelObjectiveId", "serviceLevelObjective"]
            .iter()
            .filter_map(|key| data.get(*key).cloned())
            .collect();
        check_slos(ctx.service, project.as_deref(), subject, &slo_values).await?;
        let [id_key, relation_key] = self.kind.owner_keys();
        let owners = referenced_ids(&[data.get(id_key), data.get(relation_key)]);
        if let Some(project) = project.as_deref() {
            match self.kind {
                SloOwnerKind::User => {
                    check_users_are_members(ctx.service, project, subject, &owners).await?
                }
                SloOwnerKind::Team => {
                    check_teams_are_the_projects(ctx.service, project, subject, &owners).await?
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let user_id = created
            .get("createdByUserId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| on_create.create_by.props.user_id.clone());
        self.post(ctx.service, &created, true, user_id).await;
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        // The rows are gone by the time the delete has run: read them here, the delete held to
        // them.
        let select = Map::from_iter(
            [
                "_id",
                "serviceLevelObjectiveId",
                "projectId",
                self.kind.owner_keys()[0],
            ]
            .into_iter()
            .map(|column| (column.to_string(), Value::Bool(true))),
        );
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(OwnersToDelete(rows)),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let user_id = on_delete.delete_by.props.user_id.clone();
        let rows = on_delete
            .carry_forward
            .take::<OwnersToDelete>()
            .map(|owners| owners.0)
            .unwrap_or_default();
        // Only the owners this delete really removed.
        for row in rows.iter().filter(|row| {
            row.get("_id")
                .and_then(Value::as_str)
                .and_then(|id| Uuid::parse_str(id).ok())
                .is_some_and(|id| deleted_ids.contains(&id))
        }) {
            self.post(ctx.service, row, false, user_id.clone()).await;
        }
        Ok(())
    }
}
