//! What every record's feed is written with: the feed item itself (Node's
//! `<Record>FeedService.create<Record>FeedItem`), the dashboard link and Markdown link a feed
//! item names its record by (`get<Record>LinkInDashboard`, `get<Record>MarkdownLink`), and the
//! way a feed item names a person (`FeedPersonName`, which `UserService.getUserMarkdownString`
//! answers with) or a team.
//!
//! A feed item is a side effect of what happened: writing one never fails the write it
//! describes, so [`create_feed_item`] logs what goes wrong and carries on, as Node's do. What the
//! database did not take, it tries again behind its caller.
//!
//! A person is named the way every Node feed entry and channel line names them (#10616,
//! #10668, #10669): no line says anyone's email address. Someone only invited to the project
//! is named by the name typed with their invitation, as text, or "someone who hasn't joined
//! the project yet"; a member by their name, else the part of their address before the "@",
//! as a link to their page in the project; and somebody whose standing cannot be read is
//! "Somebody".

use crate::state_changes::in_background;
use crate::{js, DashboardUrl};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::heap_future::boxed;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_runtime::again::until_it_works;
use ou_schema_ir::PgTableDescriptor;
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::fmt;
use uuid::Uuid;

/// `Blue500`: a feed item's colour when its writer names none.
pub const BLUE_500: &str = "#3b82f6";
/// `Gray500`.
pub const GRAY_500: &str = "#6b7280";
/// `Red500`.
pub const RED_500: &str = "#ef4444";
/// `Green500`.
pub const GREEN_500: &str = "#22c55e";
/// `Yellow500`.
pub const YELLOW_500: &str = "#ffbf53";
/// `Amber500`.
pub const AMBER_500: &str = "#f59e0b";
/// `Indigo500`: a fix proposed for a person's approval.
pub const INDIGO_500: &str = "#6366f1";

/// `FEED_INVITEE_UNNAMED`: someone only invited to the project, with no name typed for them
/// (or one that holds an address).
pub const FEED_INVITEE_UNNAMED: &str = "someone who hasn't joined the project yet";
/// `FEED_NOBODY_NAMED`: somebody a line cannot tell who they are - whether they are only
/// invited could not be read, or OneUptime has no name for them.
pub const FEED_NOBODY_NAMED: &str = "Somebody";

/// What a member with neither a name nor an address is called in a link to their page
/// (`FeedPersonName.readName`).
const MEMBER_WITHOUT_A_NAME: &str = "User";

/// Why a member cannot be named without a project: Node's link to their page reads the
/// project's id, and fails without one.
pub const NO_PROJECT_TO_LINK: &str =
    "A member is named by a link to their page in a project, and no project was given.";

/// A record's feed: its table, the column naming the record, and the column holding the
/// event type (`DockerHostFeed`, `dockerHostId`, `dockerHostFeedEventType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeedTable {
    /// The feed's table.
    pub table: &'static str,
    /// The column naming the record the item is about.
    pub record_column: &'static str,
    /// The column holding the item's event type.
    pub event_type_column: &'static str,
}

/// A scheduled maintenance event's feed (`ScheduledMaintenanceFeed`).
pub const SCHEDULED_MAINTENANCE_FEED: FeedTable = FeedTable {
    table: "ScheduledMaintenanceFeed",
    record_column: "scheduledMaintenanceId",
    event_type_column: "scheduledMaintenanceFeedEventType",
};

/// An on-call duty policy's feed (`OnCallDutyPolicyFeed`).
pub const ON_CALL_DUTY_POLICY_FEED: FeedTable = FeedTable {
    table: "OnCallDutyPolicyFeed",
    record_column: "onCallDutyPolicyId",
    event_type_column: "onCallDutyPolicyFeedEventType",
};

/// One feed item, as its writer hands it to `create<Record>FeedItem`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FeedItem {
    /// The record the item is about.
    pub record_id: String,
    /// The record's project.
    pub project_id: String,
    /// The item's event type (`OwnerTeamAdded`, ...).
    pub event_type: String,
    /// What the item says.
    pub feed_info_in_markdown: String,
    /// What it says beside, folded away; none when empty.
    pub more_information_in_markdown: Option<String>,
    /// Its colour; [`BLUE_500`] when none or empty.
    pub display_color: Option<String>,
    /// Who did what it says; nobody when none or empty.
    pub user_id: Option<String>,
    /// When it happened (RFC 3339); now when none.
    pub posted_at: Option<String>,
    /// Further columns of the feed's own, such as `savedFromChatMessage`.
    pub extra: Map<String, Value>,
}

/// Writes `item` into `feed` as OneUptime (`isRoot`), as Node's `create<Record>FeedItem` does:
/// an item naming no record, saying nothing, of no event type or of no project is not
/// written, and a write that fails is logged. Neither fails the caller: the row written, when
/// it was, is all it answers. An item that the database did not take is tried again in the
/// background for about a minute, and has the time of the first try.
pub async fn create_feed_item(
    service: &PgService,
    feed: FeedTable,
    item: FeedItem,
) -> Option<PgRow> {
    write_now_or_later(service, feed, Some(Uuid::now_v7()), item).await
}

/// Writes `item` as the row `id` of `feed` or, with no id, where the record's feed does not say
/// the same yet. One that the database did not take is tried again in the background.
async fn write_now_or_later(
    service: &PgService,
    feed: FeedTable,
    id: Option<Uuid>,
    mut item: FeedItem,
) -> Option<PgRow> {
    let now = || Utc::now().to_rfc3339();
    item.posted_at.get_or_insert_with(now);
    let error = match boxed(|| try_write(service, feed, id, item.clone())).await {
        Ok(row) => return row,
        Err(error) => error,
    };
    log_not_written(feed, &item, &error);
    // The database of a unit test is asked once.
    if service.primary_pool().is_some() && !error.is_refusal() {
        let service = service.clone();
        let again = boxed(|| async move {
            let write = || try_write(&service, feed, id, item.clone());
            if let Err(error) = until_it_works("writing a feed item", write).await {
                log_not_written(feed, &item, &error);
            }
        });
        in_background(again).await;
    }
    None
}

async fn try_write(
    service: &PgService,
    feed: FeedTable,
    id: Option<Uuid>,
    item: FeedItem,
) -> Result<Option<PgRow>, DbError> {
    let Some(id) = id else {
        try_create_feed_item_once(service, feed, item).await?;
        return Ok(None);
    };
    let row = try_create_feed_item_as(service, feed, id, item).await?;
    Ok(Some(row))
}

fn log_not_written(feed: FeedTable, item: &FeedItem, error: &DbError) {
    tracing::error!(
        "{}: a feed item was not written (project {}, record {}): {error}",
        feed.table,
        item.project_id,
        item.record_id
    );
}

/// [`create_feed_item`] for a step that may run twice, such as one of a create that goes on
/// after its server stopped: nothing is written when the record's feed has an item of this type
/// that says the same.
pub async fn create_feed_item_once(service: &PgService, feed: FeedTable, item: FeedItem) {
    write_now_or_later(service, feed, None, item).await;
}

/// [`create_feed_item_once`] for a caller that writes the item again when it was not written.
pub async fn try_create_feed_item_once(
    service: &PgService,
    feed: FeedTable,
    item: FeedItem,
) -> Result<(), DbError> {
    let (record_id, event_type) = (&item.record_id, &item.event_type);
    let is_written = has_feed_item(service, feed, record_id, event_type, None, |said| {
        said == item.feed_info_in_markdown
    });
    if !is_written.await? {
        try_create_feed_item(service, feed, item).await?;
    }
    Ok(())
}

/// Whether the record's feed holds an item of `event_type` whose words `is_the_one` knows: one
/// written since `since`, where that is given.
pub async fn has_feed_item(
    service: &PgService,
    feed: FeedTable,
    record_id: &str,
    event_type: &str,
    since: Option<DateTime<Utc>>,
    is_the_one: impl Fn(&str) -> bool,
) -> Result<bool, DbError> {
    let mut query = Map::from_iter([
        (feed.record_column.to_string(), json!(record_id)),
        (feed.event_type_column.to_string(), json!(event_type)),
    ]);
    if let Some(since) = since {
        let since = json!({"_type": "GreaterThanOrEqual", "value": since.to_rfc3339()});
        query.insert("createdAt".to_string(), since);
    }
    let written = service
        .find_by(
            table(feed.table)?,
            query,
            Some(&columns(&["feedInfoInMarkdown"])),
            None,
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(written
        .rows
        .iter()
        .filter_map(|row| row.get("feedInfoInMarkdown").and_then(Value::as_str))
        .any(is_the_one))
}

/// [`create_feed_item`] for a caller that writes the item again when it was not written
/// (Node's `throwIfNotWritten`): the row written, or why it was not - an item naming no
/// record, saying nothing, of no event type or of no project refused as bad data before
/// anything is written.
pub async fn try_create_feed_item(
    service: &PgService,
    feed: FeedTable,
    item: FeedItem,
) -> Result<PgRow, DbError> {
    let lacks = [
        (feed.record_column, &item.record_id),
        ("feedInfoInMarkdown", &item.feed_info_in_markdown),
        (feed.event_type_column, &item.event_type),
        ("projectId", &item.project_id),
    ]
    .into_iter()
    .find_map(|(column, value)| value.is_empty().then_some(column));
    if let Some(column) = lacks {
        return Err(DbError::BadData(format!("A feed item needs its {column}.")));
    }
    let table = table(feed.table)?;
    let FeedItem {
        record_id,
        project_id,
        event_type,
        feed_info_in_markdown,
        more_information_in_markdown,
        display_color,
        user_id,
        posted_at,
        extra,
    } = item;
    let mut row = extra;
    let display_color = display_color
        .filter(|color| !color.is_empty())
        .unwrap_or_else(|| BLUE_500.to_string());
    row.insert("displayColor".to_string(), json!(display_color));
    row.insert(feed.record_column.to_string(), json!(record_id));
    row.insert(
        "feedInfoInMarkdown".to_string(),
        json!(feed_info_in_markdown),
    );
    row.insert(feed.event_type_column.to_string(), json!(event_type));
    row.insert("projectId".to_string(), json!(project_id));
    let posted_at = posted_at.unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
    row.insert("postedAt".to_string(), json!(posted_at));
    if let Some(user_id) = user_id.filter(|user_id| !user_id.is_empty()) {
        row.insert("userId".to_string(), json!(user_id));
    }
    if let Some(more) = more_information_in_markdown.filter(|more| !more.is_empty()) {
        row.insert("moreInformationInMarkdown".to_string(), json!(more));
    }
    let created = service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    Ok(created.record)
}

/// [`try_create_feed_item`] as the row `id` of the feed: one that an earlier try has written
/// counts as written.
pub(crate) async fn try_create_feed_item_as(
    service: &PgService,
    feed: FeedTable,
    id: Uuid,
    mut item: FeedItem,
) -> Result<PgRow, DbError> {
    item.extra.insert("_id".to_string(), json!(id));
    let error = match try_create_feed_item(service, feed, item).await {
        Ok(row) => return Ok(row),
        Err(error) => error,
    };
    match find_by_id(service, feed.table, &id.to_string(), &["_id"]).await {
        Ok(Some(row)) => Ok(row),
        _ => Err(error),
    }
}

/// A kind of record's pages in the dashboard, and what a feed item's link to one calls the
/// kind (`get<Record>LinkInDashboard`, `get<Record>MarkdownLink`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordPage {
    /// The records' table.
    pub table: &'static str,
    /// What a link calls the kind ("Docker Host").
    pub label: &'static str,
    /// The route of the records' pages ("docker"): a record's is `/<project>/<route>/<id>`.
    pub route: &'static str,
}

impl RecordPage {
    /// `get<Record>LinkInDashboard`: the record's page.
    pub fn link(&self, dashboard_url: &DashboardUrl, project_id: &str, record_id: &str) -> String {
        dashboard_url.add_route(&format!("/{project_id}/{}/{record_id}", self.route))
    }

    /// `get<Record>MarkdownLink`: `[<label> <name>](<its page>)`, its name read as OneUptime -
    /// none for a record with none, or no such record. A read that fails fails the caller, as
    /// Node's does.
    pub async fn markdown_link(
        &self,
        service: &PgService,
        dashboard_url: &DashboardUrl,
        project_id: &str,
        record_id: &str,
    ) -> Result<MarkdownText, DbError> {
        let record = find_by_id(service, self.table, record_id, &["name"]).await?;
        let name = record.as_ref().and_then(|record| text_of(record, "name"));
        let link = self.link(dashboard_url, project_id, record_id);
        Ok(record_markdown_link(
            self.label,
            name.unwrap_or_default(),
            &link,
        ))
    }
}

/// How a feed names the records of one kind: as a Markdown link to the record's page
/// (`get<Record>MarkdownLink`). A [`RecordPage`] names a kind whose records all link alike; a
/// kind whose label or page depends on the record names its records its own way.
#[async_trait]
pub trait RecordLink: fmt::Debug + Send + Sync {
    /// The record `record_id` of `project_id`, as a Markdown link to its page.
    async fn markdown_link(
        &self,
        service: &PgService,
        dashboard_url: &DashboardUrl,
        project_id: &str,
        record_id: &str,
    ) -> Result<MarkdownText, DbError>;
}

#[async_trait]
impl RecordLink for RecordPage {
    async fn markdown_link(
        &self,
        service: &PgService,
        dashboard_url: &DashboardUrl,
        project_id: &str,
        record_id: &str,
    ) -> Result<MarkdownText, DbError> {
        RecordPage::markdown_link(self, service, dashboard_url, project_id, record_id).await
    }
}

/// `mdText\`[${label} ${name}](${link})\``: a record's Markdown link, `label` the kind of
/// record ("Docker Host"), `name` its name, escaped as the text of a link.
pub fn record_markdown_link(label: &'static str, name: &str, link: &str) -> MarkdownText {
    let opening = format!("[{label} ");
    FeedMarkdown::template(
        &[opening.as_str(), "](", ")"],
        &[MarkdownArg::Text(name), MarkdownArg::Text(link)],
    )
}

/// `mdText\`[${label}](${link})\``: a Markdown link whose whole text is `label`.
pub fn labelled_markdown_link(label: &'static str, link: &str) -> MarkdownText {
    let opening = format!("[{label}](");
    FeedMarkdown::template(&[opening.as_str(), ")"], &[MarkdownArg::Text(link)])
}

/// `mdText\`${text}\``: `text` escaped as a sentence's words.
pub fn text_markdown(text: &str) -> MarkdownText {
    FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(text)])
}

/// A person's page in the project (`UserService.getUserLinkInDashboard`): their teams,
/// on-call readiness and rules.
pub fn user_link(dashboard_url: &DashboardUrl, project_id: &str, user_id: &str) -> String {
    dashboard_url.add_route(&format!("/{project_id}/users/{user_id}"))
}

/// `FeedPersonNameRule.getDisplayName`: a name a line may say of somebody - trimmed, and none
/// when it is empty or holds an address (an inviter can type one as the name, and SSO can
/// send one as a member's).
pub fn display_name(name: Option<&str>) -> String {
    let trimmed = js::trim(name.unwrap_or_default());
    if trimmed.contains('@') {
        String::new()
    } else {
        trimmed.to_string()
    }
}

/// `FeedPersonNameRule.getInviteeName`: someone only invited to the project - the name typed
/// with their invitation, else [`FEED_INVITEE_UNNAMED`]; never an address, nor part of one.
pub fn invitee_name(invitee_name: Option<&str>) -> String {
    let name = display_name(invitee_name);
    if name.is_empty() {
        FEED_INVITEE_UNNAMED.to_string()
    } else {
        name
    }
}

/// `FeedPersonNameRule.getMemberName`: a member - their name, else the part of their address
/// before the "@"; empty when they have neither.
pub fn member_name(name: Option<&str>, email: Option<&str>) -> String {
    let name = display_name(name);
    if name.is_empty() {
        address_name(email)
    } else {
        name
    }
}

/// JavaScript's line terminators, which a regular expression's `.` does not match.
fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `FeedPersonNameRule.getAddressName`: the part of an address before its last "@" -
/// "ana.lee" of "ana.lee@acme.com" - without the quotes a quoted one is written in
/// (`/^"(.*)"$/`), trimmed. Empty when there is none, or what is left still holds an "@".
pub fn address_name(email: Option<&str>) -> String {
    let address = js::trim(email.unwrap_or_default());
    let Some(at) = address.rfind('@').filter(|at| *at > 0) else {
        return String::new();
    };
    let local = &address[..at];
    let unquoted = local
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .filter(|inner| !inner.chars().any(is_line_terminator))
        .unwrap_or(local);
    let local = js::trim(unquoted);
    if local.contains('@') {
        String::new()
    } else {
        local.to_string()
    }
}

/// Whether `text` is a UUID as Node's `ObjectID.isValidUUID` reads one.
pub(crate) fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// The table named `name`; an error for none.
fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    ou_db_pg::find_table(name)
        .ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

/// A select of `columns`.
pub(crate) fn columns(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect()
}

/// The first row of `table_name` whose `_id` is `id`, read as OneUptime with `select`'s
/// columns (`findOneById` with `{ isRoot: true }`).
pub(crate) async fn find_by_id(
    service: &PgService,
    table_name: &str,
    id: &str,
    select: &[&str],
) -> Result<Option<PgRow>, DbError> {
    let table = table(table_name)?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(id));
    let found = service
        .find_by(
            table,
            query,
            Some(&columns(select)),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows.into_iter().next())
}

/// The text `row` holds under `column`, if any.
pub(crate) fn text_of<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    row.get(column).and_then(Value::as_str)
}

/// The color a state or a severity has, as a hex color.
pub(crate) fn color_of(row: &PgRow) -> Option<&str> {
    let color = row.get("color")?;
    color
        .as_str()
        .or_else(|| color.get("value").and_then(Value::as_str))
}

/// `TeamService.findOneById(...).name`, read as OneUptime: the team's name, `None` for no such
/// team or a team with no name. A read that fails fails the caller, as Node's does.
pub async fn team_name(service: &PgService, team_id: &str) -> Result<Option<String>, DbError> {
    let team = find_by_id(service, "Team", team_id, &["name"]).await?;
    Ok(team
        .as_ref()
        .and_then(|team| text_of(team, "name"))
        .filter(|name| !name.is_empty())
        .map(str::to_string))
}

/// Whether somebody a line names is only invited to the project (`FeedPersonStanding`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Standing {
    /// Only invited, named as a line names them.
    Invited(String),
    /// A member.
    Member,
}

/// `FeedPersonName.readStanding`: whether `user_id` is only invited to `project_id` - one of
/// its memberships of them waits for them to accept, and none is accepted - and the name a
/// line says for them: the newest invitation's name typed for them. A member when there is
/// no project (or no person) to ask about, as `PendingInviteeProfiles` reads one; `None` when
/// it cannot be read.
async fn standing(
    service: &PgService,
    user_id: &str,
    project_id: Option<&str>,
) -> Option<Standing> {
    let project_id = project_id
        .filter(|project_id| !project_id.is_empty())
        .map(str::to_ascii_lowercase);
    let Some(project_id) = project_id.filter(|project_id| is_uuid(project_id)) else {
        return Some(Standing::Member);
    };
    let user_id = user_id.to_ascii_lowercase();
    if !is_uuid(&user_id) {
        return Some(Standing::Member);
    }
    match pending_invitee_name(service, &user_id, &project_id).await {
        Ok(Some(name)) => Some(Standing::Invited(invitee_name(name.as_deref()))),
        Ok(None) => Some(Standing::Member),
        Err(error) => {
            let message = format!(
                "Could not read whether somebody a feed entry or channel line names is only invited to the project; the line names them as Somebody (project {project_id}): {error}"
            );
            tracing::error!("{message}");
            None
        }
    }
}

/// `PendingInviteeProfiles.readWithheldProfilesInProject` of one person: `None` when they are
/// not only invited to the project; else the name typed with their newest invitation that has
/// one, trimmed (`Some(None)` when none has one).
pub async fn pending_invitee_name(
    service: &PgService,
    user_id: &str,
    project_id: &str,
) -> Result<Option<Option<String>>, DbError> {
    let team_member = table("TeamMember")?;
    let membership = |accepted: bool| {
        let mut query = Map::new();
        query.insert("userId".to_string(), json!(user_id));
        query.insert("projectId".to_string(), json!(project_id));
        query.insert("hasAcceptedInvitation".to_string(), json!(accepted));
        query
    };
    let mut sort = Map::new();
    sort.insert("createdAt".to_string(), json!("DESC"));
    let pending = service
        .find_by(
            team_member,
            membership(false),
            Some(&columns(&["inviteeName", "createdAt"])),
            Some(&sort),
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows;
    if pending.is_empty() {
        return Ok(None);
    }
    let accepted = service
        .count_by(
            team_member,
            membership(true),
            None,
            &InteractionProps::root(),
            false,
        )
        .await?;
    if accepted.count > 0 {
        return Ok(None);
    }
    let typed = pending.iter().filter_map(|row| text_of(row, "inviteeName"));
    Ok(Some(typed_name(typed).map(str::to_string)))
}

/// The first name that says something, of those typed with somebody's invitations.
fn typed_name<'a>(names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    names.map(js::trim).find(|name| !name.is_empty())
}

/// The name and the address of person `user_id`, for [`member_name`] and [`display_name`] to
/// read; `None` when there is no such person.
pub async fn user_name_parts(
    service: &PgService,
    user_id: &str,
) -> Result<Option<(Option<String>, Option<String>)>, DbError> {
    let user = find_by_id(service, "User", user_id, &["name", "email"]).await?;
    Ok(user.map(|user| {
        let column = |column: &str| text_of(&user, column).map(str::to_string);
        (column("name"), column("email"))
    }))
}

/// `FeedPersonName.getMarkdown` (`UserService.getUserMarkdownString`): a person as a feed
/// entry names them in Markdown - a member as a link to their page in the project, someone
/// only invited as text, "Somebody" when that cannot be read - and nothing for nobody: no id,
/// or no such person. A read of the person that fails fails the caller, as Node's does, and
/// so does a member named with no project to link their page in.
pub async fn user_markdown(
    service: &PgService,
    dashboard_url: &DashboardUrl,
    user_id: &str,
    project_id: Option<&str>,
) -> Result<MarkdownText, DbError> {
    if user_id.is_empty() {
        return Ok(MarkdownText::default());
    }
    let Some(user) = find_by_id(service, "User", user_id, &["name", "email"]).await? else {
        return Ok(MarkdownText::default());
    };
    match standing(service, user_id, project_id).await {
        None => Ok(text_markdown(FEED_NOBODY_NAMED)),
        Some(Standing::Invited(name)) => Ok(text_markdown(&name)),
        Some(Standing::Member) => {
            let Some(project_id) = project_id.filter(|project_id| !project_id.is_empty()) else {
                return Err(DbError::Database(NO_PROJECT_TO_LINK.to_string()));
            };
            let name = member_name(text_of(&user, "name"), text_of(&user, "email"));
            let name = if name.is_empty() {
                MEMBER_WITHOUT_A_NAME.to_string()
            } else {
                name
            };
            let link = user_link(dashboard_url, project_id, user_id);
            Ok(FeedMarkdown::template(
                &["[", "](", ")"],
                &[MarkdownArg::Text(&name), MarkdownArg::Text(&link)],
            ))
        }
    }
}

/// `FeedPersonName.getText`: the same name as plain text, for a line that places it as text
/// itself - "Somebody" for a member with neither a name nor an address - and empty for
/// nobody.
pub async fn user_text(
    service: &PgService,
    user_id: &str,
    project_id: Option<&str>,
) -> Result<String, DbError> {
    if user_id.is_empty() {
        return Ok(String::new());
    }
    let Some(user) = find_by_id(service, "User", user_id, &["name", "email"]).await? else {
        return Ok(String::new());
    };
    Ok(match standing(service, user_id, project_id).await {
        None => FEED_NOBODY_NAMED.to_string(),
        Some(Standing::Invited(name)) => name,
        Some(Standing::Member) => member_text(text_of(&user, "name"), text_of(&user, "email")),
    })
}

/// A member's name as text: "Somebody" with neither a name nor an address.
fn member_text(name: Option<&str>, email: Option<&str>) -> String {
    let name = member_name(name, email);
    if name.is_empty() {
        FEED_NOBODY_NAMED.to_string()
    } else {
        name
    }
}

/// [`user_text`] of several people at once, by their ids: for what is written from many rows, as
/// a summary is. Nobody is in it of whom nothing is known.
pub async fn names_in_lines(
    pool: &PgPool,
    project_id: Uuid,
    user_ids: &[Uuid],
) -> Result<HashMap<Uuid, String>, sqlx::Error> {
    type PersonNameRow = (
        Uuid,
        Option<String>,
        Option<String>,
        Option<bool>,
        Vec<Option<String>>,
    );
    if user_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let people: Vec<PersonNameRow> = sqlx::query_as(
        r#"SELECT u."_id", u."name", u."email", bool_or(m."hasAcceptedInvitation"),
                  array_agg(m."inviteeName"::text ORDER BY m."createdAt" DESC)
             FROM "User" u
             LEFT JOIN "TeamMember" m
               ON m."userId" = u."_id" AND m."projectId" = $2 AND m."deletedAt" IS NULL
            WHERE u."_id" = ANY($1) AND u."deletedAt" IS NULL
            GROUP BY u."_id", u."name", u."email""#,
    )
    .bind(user_ids)
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    Ok(people
        .into_iter()
        .map(|(id, name, email, has_joined, typed)| {
            let name = if has_joined == Some(false) {
                invitee_name(typed_name(typed.iter().flatten().map(String::as_str)))
            } else {
                member_text(name.as_deref(), email.as_deref())
            };
            (id, name)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_s_page_is_their_page_in_the_project() {
        assert_eq!(
            user_link(
                &DashboardUrl::new(true, "oneuptime.example.com"),
                "p1",
                "u1"
            ),
            "https://oneuptime.example.com/dashboard/p1/users/u1"
        );
    }

    #[test]
    fn a_markdown_link_escapes_the_name_and_keeps_the_label() {
        assert_eq!(
            record_markdown_link(
                "Docker Host",
                "web-1",
                "http://localhost/dashboard/p/docker/d"
            )
            .as_str(),
            "[Docker Host web-1](http://localhost/dashboard/p/docker/d)"
        );
        assert_eq!(
            record_markdown_link("Database", "a]b", "http://x/d").as_str(),
            "[Database a\\]b](http://x/d)"
        );
        assert_eq!(
            labelled_markdown_link("Scheduled Maintenance", "http://x/s").as_str(),
            "[Scheduled Maintenance](http://x/s)"
        );
        assert_eq!(text_markdown("Somebody").as_str(), "Somebody");
        assert_eq!(text_markdown("a *b*").as_str(), "a \\*b\\*");
    }

    #[test]
    fn a_person_is_named_by_node_s_rule() {
        assert_eq!(display_name(Some("  Ada Lovelace ")), "Ada Lovelace");
        assert_eq!(display_name(Some("ada@example.com")), "");
        assert_eq!(display_name(None), "");
        assert_eq!(invitee_name(Some(" Bo ")), "Bo");
        assert_eq!(invitee_name(Some("bo@example.com")), FEED_INVITEE_UNNAMED);
        assert_eq!(invitee_name(None), FEED_INVITEE_UNNAMED);
        assert_eq!(member_name(Some("Ada"), Some("x@y.z")), "Ada");
        assert_eq!(
            member_name(Some(" "), Some(" ana.lee@acme.com ")),
            "ana.lee"
        );
        assert_eq!(member_name(None, None), "");
        for (email, name) in [
            ("\"ana lee\"@acme.com", "ana lee"),
            ("\"ana\nlee\"@acme.com", "\"ana\nlee\""),
            ("a@b@acme.com", ""),
            ("\"a@b\"@acme.com", ""),
            ("@acme.com", ""),
            ("acme.com", ""),
            ("\" ana \"@acme.com", "ana"),
        ] {
            assert_eq!(address_name(Some(email)), name, "{email:?}");
        }
    }

    #[test]
    fn a_table_is_found_by_its_name() {
        assert!(table("TeamMember").is_ok());
        assert_eq!(
            table("NoSuchTable").err(),
            Some(DbError::Database(
                "No table is named NoSuchTable.".to_string()
            ))
        );
    }

    #[test]
    fn a_uuid_is_one_node_reads_as_one() {
        assert!(is_uuid("6F1B8C2E-3d4a-4b5c-8d6e-7f8091a2b3c4"));
        assert!(!is_uuid("6f1b8c2e3d4a4b5c8d6e7f8091a2b3c4"));
        assert!(!is_uuid("6f1b8c2e-3d4a-4b5c-8d6e-7f8091a2b3cg"));
        assert!(!is_uuid("6f1b8c2e-3d4a-4b5c-8d6e_7f8091a2b3c4"));
    }
}
