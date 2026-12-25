//! What an SLO's feed hears of people: a line for each change of an SLO (Node's
//! `ServiceLevelObjectiveService`) and of its burn rate rules
//! (`ServiceLevelObjectiveBurnRateRuleService`), in the words of [`crate::slo_history`] and with
//! the person who made it.
//!
//! A line tells of a write that is done already, so what goes wrong here is logged and fails
//! none.

use super::common::{date_text, id_of, now, object, select, table, text_of};
use crate::slo_feed::{slo_markdown_link, to_slo_feed_markdown, SLO_FEED};
use crate::slo_history::{
    self, boolean, ids, Column, Line, RULE_COLUMNS, SLO_ARCHIVED, SLO_COLUMNS, SLO_ENABLED,
    SLO_MONITORS,
};
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnCreate, OnDelete,
    OnUpdate, PgRow, PgService, UpdateBy,
};
use ou_model_hooks::feed::{create_feed_item, user_markdown, FeedItem};
use ou_model_hooks::resource_defaults::is_default_rule_of_a_new_slo;
use ou_model_hooks::{slo_owners, DashboardUrl};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::{LIMIT_MAX, LIMIT_PER_PROJECT};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

/// What every line about an SLO reads of it: whether it is on and archived words the lines of
/// both, whichever changed.
const OF_AN_SLO: [&str; 5] = ["_id", "projectId", "name", "isEnabled", "isArchived"];

/// What every line about a burn rate rule reads of it.
const OF_A_RULE: [&str; 4] = ["_id", "projectId", "serviceLevelObjectiveId", "name"];

/// When a burn rate rule fires.
const FIRES_ON: [&str; 3] = [
    "burnRateThreshold",
    "longWindowInMinutes",
    "shortWindowInMinutes",
];

fn uuid_of(row: &PgRow, column: &str) -> Option<Uuid> {
    id_of(row, column).and_then(|id| Uuid::parse_str(&id).ok())
}

/// A select of `also`, and of what is compared of `columns`.
fn fields(columns: &[Column], also: &[&[&str]]) -> Map<String, Value> {
    let mut fields = select(&also.concat());
    for column in columns {
        column.select(&mut fields);
    }
    fields
}

/// The rows of `of` that `query` names, as they are now, the oldest first.
async fn rows_of(
    service: &PgService,
    of: &'static PgTableDescriptor,
    query: Map<String, Value>,
    fields: &Map<String, Value>,
    most: u32,
) -> Result<Vec<PgRow>, DbError> {
    let found = service
        .find_by(
            of,
            query,
            Some(fields),
            Some(&object([("createdAt", json!("ASC"))])),
            0,
            most,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    Ok(found.rows)
}

/// The feed of one SLO, for the lines of one write.
struct Feed<'a> {
    service: &'a PgService,
    project: Uuid,
    slo: Uuid,
    /// Who made the write; nobody for an API key and for OneUptime itself.
    user: Option<String>,
    /// When it was made.
    at: String,
}

impl Feed<'_> {
    async fn say(&self, line: Line) {
        let (said, more) = to_slo_feed_markdown(&line.says);
        let item = FeedItem {
            record_id: self.slo.to_string(),
            project_id: self.project.to_string(),
            event_type: line.event_type.to_string(),
            feed_info_in_markdown: said,
            more_information_in_markdown: Some(more),
            display_color: Some(line.color.to_string()),
            user_id: self.user.clone(),
            posted_at: Some(self.at.clone()),
            ..FeedItem::default()
        };
        create_feed_item(self.service, SLO_FEED, item).await;
    }
}

/// What an update carries to its success: the columns it writes that are told, and its rows as
/// they were before it.
struct Before {
    columns: Vec<Column>,
    rows: Vec<PgRow>,
}

/// Reads the rows `update_by` writes when it writes one of `columns`, and holds it to them. An
/// update whose rows cannot be read goes on, and is not told.
async fn read_before(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    columns: impl Iterator<Item = Column>,
    also: &[&str],
) -> CarryForward {
    let columns: Vec<Column> = columns
        .filter(|column| column.is_written_by(update_by))
        .collect();
    if columns.is_empty() {
        return CarryForward::default();
    }
    let fields = fields(&columns, &[also]);
    let read = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &fields)
        .await;
    match read {
        Ok(rows) => CarryForward::new(Before { columns, rows }),
        Err(error) => {
            tracing::error!(
                "Could not read the rows of {} before an update, for their SLOs' feeds: {error}",
                ctx.table.table_name
            );
            CarryForward::default()
        }
    }
}

/// The told columns an update wrote, and each row it wrote before it and as it is now.
async fn read_after(
    ctx: HookContext<'_>,
    on_update: &mut OnUpdate,
    updated_ids: &[Uuid],
    also: &[&str],
) -> Option<(Vec<Column>, Vec<(PgRow, PgRow)>)> {
    let Before { columns, rows } = on_update.carry_forward.take::<Before>()?;
    if updated_ids.is_empty() {
        return None;
    }
    let query = object([("_id", json!({ "_type": "Includes", "value": updated_ids }))]);
    let fields = fields(&columns, &[also]);
    let after = match rows_of(ctx.service, ctx.table, query, &fields, LIMIT_MAX).await {
        Ok(after) => after,
        Err(error) => {
            tracing::error!(
                "Could not read the rows of {} after an update, for their SLOs' feeds: {error}",
                ctx.table.table_name
            );
            return None;
        }
    };
    let mut before: HashMap<Uuid, PgRow> = rows
        .into_iter()
        .filter_map(|row| Some((uuid_of(&row, "_id")?, row)))
        .collect();
    let written = after
        .into_iter()
        .filter_map(|is| Some((before.remove(&uuid_of(&is, "_id")?)?, is)))
        .collect();
    Some((columns, written))
}

/// The hooks of `ServiceLevelObjective` that tell its feed what people do to it.
#[derive(Debug, Clone)]
pub(super) struct SloHistoryHooks {
    dashboard_url: DashboardUrl,
}

impl SloHistoryHooks {
    pub(super) fn new(dashboard_url: DashboardUrl) -> Self {
        Self { dashboard_url }
    }

    /// Tells that the SLO `slo` was made, with the rules it was made with.
    async fn tell_of_create(
        &self,
        ctx: HookContext<'_>,
        (project, slo): (Uuid, Uuid),
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        // As it is saved: the database fills in what the create leaves out.
        let of_a_create = fields(&SLO_COLUMNS, &[&["createdAt", "createdByUserId"]]);
        let the_slo = object([("_id", json!(slo))]);
        let saved = rows_of(ctx.service, ctx.table, the_slo, &of_a_create, 1).await?;
        let Some(saved) = saved.into_iter().next() else {
            return Ok(());
        };
        let rules = rows_of(
            ctx.service,
            table("ServiceLevelObjectiveBurnRateRule")?,
            object([
                ("serviceLevelObjectiveId", json!(slo)),
                ("projectId", json!(project)),
            ]),
            &fields(&[], &[&OF_A_RULE, &FIRES_ON]),
            LIMIT_PER_PROJECT,
        )
        .await?;
        let mut user = id_of(&saved, "createdByUserId").or_else(|| props.user_id.clone());
        let mut by = None;
        if let Some(id) = &user {
            let project = project.to_string();
            let person =
                user_markdown(ctx.service, &self.dashboard_url, id, Some(&project)).await?;
            by = Some(person).filter(|person| !person.is_empty());
        }
        if by.is_none() {
            user = None;
        }
        let name = text_of(&saved, "name").unwrap_or_default();
        let link = slo_markdown_link(&self.dashboard_url, project, slo, name);
        // The moment it was made, so that the line comes before what the create set off.
        let at = text_of(&saved, "createdAt").map(str::to_string);
        let feed = Feed {
            service: ctx.service,
            project,
            slo,
            user,
            at: at.unwrap_or_else(|| date_text(now())),
        };
        feed.say(slo_history::created(&link, by.as_ref(), &saved, &rules))
            .await;
        Ok(())
    }

    /// The lines about the monitors a hand-made write added and took off: what it asks for
    /// against what was there. A monitor rule may have moved others by now, and writes its own.
    fn monitors_moved(
        &self,
        project: Uuid,
        (was, is): (&PgRow, &PgRow),
        update_by: &UpdateBy,
    ) -> [(Vec<(String, String)>, bool); 2] {
        let before = ids(was.get("monitors"));
        let mut asked = match update_by.data.get("monitors") {
            Some(list) => ids(Some(list)),
            None => before.clone(),
        };
        let lists = update_by.list_changes.as_ref();
        if let Some(change) = lists.and_then(|lists| lists.get("monitors")) {
            asked.extend(change.add.iter().map(Uuid::to_string));
            for id in &change.remove {
                asked.remove(&id.to_string());
            }
        }
        let names: HashMap<String, &str> = [was, is]
            .into_iter()
            .filter_map(|row| row.get("monitors")?.as_array())
            .flatten()
            .filter_map(|monitor| {
                let id = ou_db_pg::relation_id::read(monitor)?;
                Some((id, monitor.get("name")?.as_str()?))
            })
            .collect();
        let monitors = |ids: BTreeSet<String>| {
            ids.into_iter()
                .map(|id| {
                    let page = format!("/{project}/monitors/{id}");
                    let name = names.get(&id).copied().unwrap_or_default();
                    (name.to_string(), self.dashboard_url.add_route(&page))
                })
                .collect()
        };
        [
            (monitors(&asked - &before), true),
            (monitors(&before - &asked), false),
        ]
    }

    /// The lines about one SLO an update wrote: `was` before it, `is` now.
    fn lines(
        &self,
        (project, slo): (Uuid, Uuid),
        columns: &[Column],
        (was, is): (&PgRow, &PgRow),
        update_by: &UpdateBy,
    ) -> Vec<Line> {
        let name = text_of(is, "name").unwrap_or_default();
        let link = slo_markdown_link(&self.dashboard_url, project, slo, name);
        let is_enabled = boolean(is, "isEnabled") != Some(false);
        let is_archived = boolean(is, "isArchived") == Some(true);
        let changed = |column: &Column| columns.contains(column) && !column.is_same(was, is);
        let mut lines = Vec::new();
        if changed(&SLO_ARCHIVED) {
            lines.push(slo_history::archived(&link, is_archived, is_enabled));
        }
        if changed(&SLO_ENABLED) {
            lines.push(slo_history::switched(&link, is_enabled, is_archived));
        }
        let others: Vec<Column> = SLO_COLUMNS
            .into_iter()
            .filter(|column| columns.contains(column))
            .collect();
        let changes = slo_history::changes(&others, was, is);
        if !changes.is_empty() {
            lines.push(slo_history::updated(&link, &changes));
        }
        if columns.contains(&SLO_MONITORS) {
            for (monitors, were_added) in self.monitors_moved(project, (was, is), update_by) {
                if !monitors.is_empty() {
                    lines.push(slo_history::monitors_changed(&link, monitors, were_added));
                }
            }
        }
        lines
    }
}

#[async_trait]
impl ModelHooks for SloHistoryHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(project), Some(slo)) =
            (uuid_of(&created, "projectId"), uuid_of(&created, "_id"))
        {
            let props = &on_create.create_by.props;
            if let Err(error) = self.tell_of_create(ctx, (project, slo), props).await {
                tracing::error!(
                    project_id = %project,
                    "Could not write in the feed of SLO {slo} that it was created: {error}"
                );
            }
        }
        Ok(created)
    }

    /// Monitors are told of a hand-made write alone: OneUptime writes them for the SLO's monitor
    /// rules, and tells of those itself.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let by_hand = (!update_by.props.is_root).then_some(SLO_MONITORS);
        let columns = SLO_COLUMNS
            .into_iter()
            .chain([SLO_ENABLED, SLO_ARCHIVED])
            .chain(by_hand);
        let carried = read_before(ctx, &mut update_by, columns, &OF_AN_SLO).await;
        Ok(OnUpdate::with_carry_forward(update_by, carried))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let at = date_text(now());
        let Some((columns, written)) = read_after(ctx, on_update, updated_ids, &OF_AN_SLO).await
        else {
            return Ok(());
        };
        let update_by = &on_update.update_by;
        for (was, is) in &written {
            let (Some(project), Some(slo)) = (uuid_of(is, "projectId"), uuid_of(is, "_id")) else {
                continue;
            };
            let feed = Feed {
                service: ctx.service,
                project,
                slo,
                user: update_by.props.user_id.clone(),
                at: at.clone(),
            };
            for line in self.lines((project, slo), &columns, (was, is), update_by) {
                feed.say(line).await;
            }
        }
        Ok(())
    }
}

/// The hooks of `ServiceLevelObjectiveBurnRateRule` that tell the feed of its SLO what people do
/// to it.
#[derive(Debug, Clone)]
pub(super) struct BurnRateRuleHistoryHooks {
    dashboard_url: DashboardUrl,
}

impl BurnRateRuleHistoryHooks {
    pub(super) fn new(dashboard_url: DashboardUrl) -> Self {
        Self { dashboard_url }
    }

    /// Writes the line `say` makes of `rule` around the link of its SLO.
    async fn tell(
        &self,
        service: &PgService,
        rule: &PgRow,
        (user, at): (Option<String>, String),
        say: impl FnOnce(&ou_markdown::MarkdownText) -> Line + Send,
    ) {
        let (Some(project), Some(slo)) = (
            uuid_of(rule, "projectId"),
            uuid_of(rule, "serviceLevelObjectiveId"),
        ) else {
            return;
        };
        let ids = (project.to_string(), slo.to_string());
        let link = slo_owners::slo_markdown_link(service, &self.dashboard_url, &ids.0, &ids.1);
        let link = match link.await {
            Ok(link) => link,
            Err(error) => {
                tracing::error!(
                    project_id = %project,
                    "Could not read SLO {slo} to write in its feed of a burn rate rule: {error}"
                );
                return;
            }
        };
        let feed = Feed {
            service,
            project,
            slo,
            user,
            at,
        };
        feed.say(say(&link)).await;
    }
}

#[async_trait]
impl ModelHooks for BurnRateRuleHistoryHooks {
    /// A rule every SLO is made with is named in the line that says the SLO was created.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(rule) = uuid_of(&created, "_id") else {
            return Ok(created);
        };
        if is_default_rule_of_a_new_slo(&on_create.create_by) {
            return Ok(created);
        }
        let of_a_create = fields(
            &[],
            &[
                &OF_A_RULE,
                &FIRES_ON,
                &["isEnabled", "shouldCreateAlert", "shouldCreateIncident"],
                &["createdAt", "createdByUserId"],
            ],
        );
        // As it is saved: the database fills in what the create leaves out.
        let the_rule = object([("_id", json!(rule))]);
        match rows_of(ctx.service, ctx.table, the_rule, &of_a_create, 1).await {
            Ok(saved) => {
                for rule in &saved {
                    let by = id_of(rule, "createdByUserId")
                        .or_else(|| on_create.create_by.props.user_id.clone());
                    let at = text_of(rule, "createdAt").map(str::to_string);
                    let at = at.unwrap_or_else(|| date_text(now()));
                    self.tell(ctx.service, rule, (by, at), |link| {
                        slo_history::rule_added(link, rule)
                    })
                    .await;
                }
            }
            Err(error) => {
                tracing::error!("Could not read burn rate rule {rule} for its SLO's feed: {error}");
            }
        }
        Ok(created)
    }

    /// OneUptime writes a rule's columns only for reasons of its own.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.props.is_root {
            return Ok(OnUpdate::new(update_by));
        }
        let columns = RULE_COLUMNS.into_iter();
        let carried = read_before(ctx, &mut update_by, columns, &OF_A_RULE).await;
        Ok(OnUpdate::with_carry_forward(update_by, carried))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let at = date_text(now());
        let Some((columns, written)) = read_after(ctx, on_update, updated_ids, &OF_A_RULE).await
        else {
            return Ok(());
        };
        let user = &on_update.update_by.props.user_id;
        for (was, is) in &written {
            let changes = slo_history::changes(&columns, was, is);
            if !changes.is_empty() {
                self.tell(ctx.service, is, (user.clone(), at.clone()), |link| {
                    slo_history::rule_changed(link, is, &changes)
                })
                .await;
            }
        }
        Ok(())
    }

    /// The rules the delete removes, read while they are there.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let fields = fields(&[], &[&OF_A_RULE, &FIRES_ON]);
        let read = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &fields)
            .await;
        let carried = match read {
            Ok(rows) => CarryForward::new(rows),
            Err(error) => {
                tracing::error!(
                    "Could not read burn rate rules before a delete, for their SLOs' feeds: {error}"
                );
                CarryForward::default()
            }
        };
        Ok(OnDelete::with_carry_forward(delete_by, carried))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let at = date_text(now());
        let user = on_delete.delete_by.props.user_id.clone();
        let rules = on_delete.carry_forward.take::<Vec<PgRow>>();
        for rule in rules.unwrap_or_default() {
            if uuid_of(&rule, "_id").is_some_and(|id| deleted_ids.contains(&id)) {
                self.tell(ctx.service, &rule, (user.clone(), at.clone()), |link| {
                    slo_history::rule_removed(link, &rule)
                })
                .await;
            }
        }
        Ok(())
    }
}
