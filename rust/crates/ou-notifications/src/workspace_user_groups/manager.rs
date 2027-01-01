//! WHAT THE SCHEDULE PAGE'S USER GROUP CARD ASKS OF THE SERVER (Node's
//! `WorkspaceUserGroupManager`): the groups that follow a schedule, drawn as
//! they are; the user groups and tags the workspace has, for the Connect
//! form; connecting one - picked, or made new - and disconnecting it; and
//! Try again.
//!
//! Everything a person asks is read and written with their own permissions
//! in their own project: a schedule they may not read, or a group, is
//! answered like one that is not there, and a group that follows only
//! schedules they may not change is left as it is, here and in the
//! workspace. What OneUptime reads to draw it - names of the people on
//! call, the workspace - it reads itself, once the person may read the
//! group.

use std::cmp::Ordering;
use std::fmt;

use ou_db_pg::{
    find_table, relation_id, DbError, DeleteBy, InteractionProps, ListChange, ListChanges, PgRow,
};
use ou_wire::ExceptionCode;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

use super::engine::{ProjectAuth, ScheduleOnCall, WorkspaceUserGroupSync};
use super::organization;
use super::slack::{slack_user_group_description, SlackUserGroupInfo};
use super::teams::{installed_teams, TagInfo, TeamsConnection};
use super::{
    is_valid_slack_user_group_handle, iso_time, locale_compare, read_slack_user_group_handle,
    read_sync_state, GroupWorkspace, LeftOutReason, Problem, UserGroupError,
    MICROSOFT_TEAMS_TAG_NAME_MAX_LENGTH, SLACK_USER_GROUP_NAME_MAX_LENGTH,
    WORKSPACE_USER_GROUP_TABLE,
};
use crate::slack::SlackClient;

/// What a person is told for a schedule they may not read, or that is not
/// there (`NOT_FOUND_SCHEDULE_MESSAGE`).
pub const NOT_FOUND_SCHEDULE_MESSAGE: &str =
    "This on-call schedule was not found in this project, or you do not have access to it.";

/// What a person is told for a group they may not read, or that is not
/// there (`NOT_FOUND_GROUP_MESSAGE`).
pub const NOT_FOUND_GROUP_MESSAGE: &str =
    "This user group was not found in this project, or you do not have access to it.";

/// What a person is told for a group that follows only schedules their role to change them does
/// not reach: another team's.
const GROUP_OF_OTHERS_MESSAGE: &str = "This user group follows on-call schedules that you do not have permission to change. Ask a project admin to make this change.";

/// The most records of a project read for one answer (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: u32 = 10_000;

/// Why a request of the card could not be answered: in Node's words, with
/// the exception it throws.
#[derive(Debug, Clone, PartialEq)]
pub enum ManagerError {
    /// `BadDataException` (400).
    BadData(String),
    /// `NotFoundException` (404).
    NotFound(String),
    /// What reading or writing a record with the person's permissions
    /// refused, as the database service words it.
    Db(DbError),
}

impl ManagerError {
    /// The exception the route answers with.
    pub fn code(&self) -> ExceptionCode {
        match self {
            Self::BadData(_) => ExceptionCode::BadDataException,
            Self::NotFound(_) => ExceptionCode::NotFoundException,
            Self::Db(err) => err.exception_code(),
        }
    }

    /// Its words.
    pub fn message(&self) -> String {
        match self {
            Self::BadData(message) | Self::NotFound(message) => message.clone(),
            Self::Db(err) => err.to_string(),
        }
    }
}

impl fmt::Display for ManagerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for ManagerError {}

impl From<DbError> for ManagerError {
    fn from(err: DbError) -> Self {
        Self::Db(err)
    }
}

fn group_of_others() -> ManagerError {
    DbError::NotAuthorized(GROUP_OF_OTHERS_MESSAGE.to_string()).into()
}

fn bad_data(message: impl Into<String>) -> ManagerError {
    ManagerError::BadData(message.into())
}

/// What the Connect form sends (`WorkspaceUserGroupConnectRequest`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectRequest {
    /// The schedule to connect, as sent.
    pub on_call_duty_policy_schedule_id: String,
    /// Slack or Microsoft Teams; none for anything else.
    pub workspace_type: Option<GroupWorkspace>,
    /// An existing user group or tag, by its workspace id.
    pub workspace_group_id: Option<String>,
    /// Slack: a new user group to create, with its name and handle.
    pub new_group_name: Option<String>,
    /// Slack: the new group's handle.
    pub new_group_handle: Option<String>,
    /// Microsoft Teams: the team; Slack installed for a whole Enterprise
    /// organization: the workspace the group is in.
    pub workspace_team_id: Option<String>,
    /// Microsoft Teams: the tag's name (used, or created).
    pub tag_name: Option<String>,
}

/// Somebody, as the card names them (`WorkspaceUserGroupPersonView`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonView {
    /// Their OneUptime user id.
    pub user_id: String,
    /// Their name.
    pub name: String,
    /// Their email address.
    pub email: String,
}

/// A schedule a group follows, as the card draws it
/// (`WorkspaceUserGroupScheduleView`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleView {
    /// The schedule.
    pub schedule_id: String,
    /// Its name.
    pub name: String,
    /// Who the schedule's page says is on call now; none for nobody.
    pub on_call_now: Option<PersonView>,
}

/// Somebody on call who is not in the group, and why
/// (`WorkspaceUserGroupLeftOutView`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftOutView {
    /// Who.
    #[serde(flatten)]
    pub person: PersonView,
    /// Why.
    pub reason: LeftOutReason,
}

/// One group as the card draws it (`WorkspaceUserGroupView`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupView {
    /// The OneUptime record.
    pub workspace_user_group_id: String,
    /// `Slack` or `MicrosoftTeams`.
    pub workspace_type: &'static str,
    /// Slack: the group's name. Teams: the tag's name.
    pub name: String,
    /// Slack: its handle, without the `@`. Teams: none.
    pub handle: Option<String>,
    /// Teams: the team the tag is in. Slack installed for a whole
    /// Enterprise organization: the workspace the group is in.
    pub team_name: Option<String>,
    /// This schedule first, then the others it follows, by name.
    pub schedules: Vec<ScheduleView>,
    /// Who OneUptime put in it at its last sync.
    pub members: Vec<PersonView>,
    /// Who is on call but not in it, and why.
    pub left_out: Vec<LeftOutView>,
    /// Whether OneUptime turned it off (or emptied the tag).
    pub is_turned_off: bool,
    /// What stopped the last sync.
    pub problem: Option<Problem>,
    /// The workspace's own words for it.
    pub problem_detail: Option<String>,
    /// When it last matched who was on call (ISO 8601); none for never.
    pub synced_at: Option<String>,
    /// When OneUptime last looked at it (ISO 8601); none for never.
    pub checked_at: Option<String>,
}

/// A user group the workspace has, as the Connect form offers it
/// (`WorkspaceAvailableUserGroup`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailableGroup {
    /// The group's id in Slack, or the tag's in Teams.
    pub workspace_group_id: String,
    /// Its name.
    pub name: String,
    /// Its handle (Slack).
    pub handle: Option<String>,
    /// How many people it has now; none when the workspace did not say.
    pub user_count: Option<i64>,
    /// Turned off in Slack.
    pub is_turned_off: bool,
    /// The record that keeps it in step already, when one does.
    pub workspace_user_group_id: Option<String>,
    /// The schedules it follows already, by name.
    pub follows_schedule_names: Vec<String>,
}

/// A team a tag can be in, or a workspace of a Slack Enterprise
/// organization a group can be in (`WorkspaceUserGroupTeam`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupTeam {
    /// Its id.
    pub team_id: String,
    /// Its name.
    pub name: String,
}

/// What the Connect form offers: the groups, and the teams to pick from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Available {
    /// The groups or tags.
    pub groups: Vec<AvailableGroup>,
    /// The teams (or Slack workspaces) to pick from.
    pub teams: Vec<GroupTeam>,
}

/// The Slack workspace user groups are in (`SlackUserGroupWorkspace`).
#[derive(Debug, Clone)]
struct SlackWorkspace {
    team_id: String,
    is_organization: bool,
    workspaces: Vec<GroupTeam>,
}

/// A group picked to connect, as the workspace names it.
#[derive(Debug, Clone)]
struct Picked {
    workspace_group_id: String,
    workspace_team_id: Option<String>,
    name: String,
    handle: Option<String>,
}

/// What the card asks, answered with the engine's stores and providers.
#[derive(Debug, Clone, Copy)]
pub struct WorkspaceUserGroupManager<'a> {
    engine: &'a WorkspaceUserGroupSync,
}

impl<'a> WorkspaceUserGroupManager<'a> {
    /// The card's answers, on `engine`.
    pub fn new(engine: &'a WorkspaceUserGroupSync) -> Self {
        Self { engine }
    }

    /// The groups that follow a schedule, each as the card draws it
    /// (`getViewsForSchedule`): Slack first, then Microsoft Teams.
    pub async fn views_for_schedule(
        &self,
        schedule_id: Uuid,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<Vec<GroupView>, ManagerError> {
        self.readable_schedule(schedule_id, project_id, props)
            .await?;
        let mut query = Map::new();
        query.insert("projectId".into(), json!(project_id.to_string()));
        query.insert(
            "onCallDutyPolicySchedules".into(),
            json!({ "_type": "Includes", "value": [schedule_id.to_string()] }),
        );
        let groups = self
            .find(
                WORKSPACE_USER_GROUP_TABLE,
                query,
                &["_id"],
                props,
                LIMIT_PER_PROJECT,
            )
            .await?;
        let mut views = Vec::new();
        for group in groups {
            let Some(id) = row_id(&group) else {
                continue;
            };
            if let Some(view) = self.view(id, Some(schedule_id), project_id, props).await? {
                views.push(view);
            }
        }
        views.sort_by(|a, b| {
            let order = |view: &GroupView| {
                GroupWorkspace::parse(view.workspace_type).map(GroupWorkspace::order)
            };
            order(a).cmp(&order(b)).then_with(|| {
                locale_compare(
                    a.handle.as_deref().unwrap_or(&a.name),
                    b.handle.as_deref().unwrap_or(&b.name),
                )
            })
        });
        Ok(views)
    }

    /// One group as the card draws it, for a person who may read it
    /// (`getView`); none when they may not, or it is gone.
    pub async fn view(
        &self,
        group_id: Uuid,
        schedule_id: Option<Uuid>,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<Option<GroupView>, ManagerError> {
        let mut query = Map::new();
        query.insert("_id".into(), json!(group_id.to_string()));
        query.insert("projectId".into(), json!(project_id.to_string()));
        if self
            .find(WORKSPACE_USER_GROUP_TABLE, query, &["_id"], props, 1)
            .await?
            .is_empty()
        {
            return Ok(None);
        }

        // Read as OneUptime now the person may read it: its schedules' people.
        let Some(group) = sqlx::query(
            r#"SELECT "workspaceType", "workspaceTeamId", "name", "handle", "syncState", "syncedAt"
               FROM "WorkspaceUserGroup" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(group_id)
        .fetch_optional(self.engine.pool())
        .await
        .map_err(|err| DbError::Database(err.to_string()))?
        else {
            return Ok(None);
        };
        let text = |column: &str| {
            group
                .try_get::<Option<String>, _>(column)
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        let Some(workspace) = GroupWorkspace::parse(&text("workspaceType")) else {
            return Ok(None);
        };
        let schedule_ids: Vec<String> = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "onCallDutyPolicyScheduleId" FROM "WorkspaceUserGroupOnCallDutyPolicySchedule"
               WHERE "workspaceUserGroupId" = $1"#,
        )
        .bind(group_id)
        .fetch_all(self.engine.pool())
        .await
        .map_err(|err| DbError::Database(err.to_string()))?
        .into_iter()
        .map(|id| id.to_string())
        .collect();

        // The schedules as the person may read them: one they may not is
        // left out of the card, not named.
        let schedules = if schedule_ids.is_empty() {
            Vec::new()
        } else {
            let mut query = Map::new();
            query.insert(
                "_id".into(),
                json!({ "_type": "Includes", "value": schedule_ids }),
            );
            query.insert("projectId".into(), json!(project_id.to_string()));
            self.find(
                "OnCallDutyPolicySchedule",
                query,
                &["_id", "name", "currentUserIdOnRoster"],
                props,
                LIMIT_PER_PROJECT,
            )
            .await?
            .iter()
            .filter_map(schedule_of)
            .collect::<Vec<ScheduleOnCall>>()
        };
        let state = read_sync_state(
            group
                .try_get::<Option<Value>, _>("syncState")
                .ok()
                .flatten()
                .as_ref(),
        );

        let mut user_ids: Vec<String> = schedules
            .iter()
            .filter_map(|schedule| schedule.current_user_id.clone())
            .collect();
        if let Some(state) = &state {
            user_ids.extend(state.members.iter().map(|member| member.user_id.clone()));
            user_ids.extend(state.left_out.iter().map(|person| person.user_id.clone()));
        }
        let people = self.people(&user_ids).await?;
        let person_of = |user_id: &str| {
            people
                .iter()
                .find(|person| person.user_id.eq_ignore_ascii_case(user_id))
                .cloned()
                .unwrap_or_else(|| PersonView {
                    user_id: user_id.to_string(),
                    name: String::new(),
                    email: String::new(),
                })
        };

        let this_schedule = schedule_id.map(|id| id.to_string()).unwrap_or_default();
        let mut schedule_views: Vec<ScheduleView> = schedules
            .iter()
            .map(|schedule| ScheduleView {
                schedule_id: schedule.id.clone(),
                name: schedule.name.clone(),
                on_call_now: schedule.current_user_id.as_deref().map(person_of),
            })
            .collect();
        schedule_views.sort_by(|a, b| {
            if a.schedule_id == this_schedule {
                return Ordering::Less;
            }
            if b.schedule_id == this_schedule {
                return Ordering::Greater;
            }
            locale_compare(&a.name, &b.name)
        });

        let team_id = text("workspaceTeamId");
        let team_name = match workspace {
            GroupWorkspace::MicrosoftTeams => self.team_name(project_id, &team_id).await?,
            GroupWorkspace::Slack => self.slack_workspace_name(project_id, &team_id).await?,
        };
        let synced_at = group
            .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("syncedAt")
            .ok()
            .flatten()
            .map(iso_time);

        Ok(Some(GroupView {
            workspace_user_group_id: group_id.to_string(),
            workspace_type: workspace.as_str(),
            name: text("name"),
            handle: Some(text("handle")).filter(|handle| !handle.is_empty()),
            team_name,
            schedules: schedule_views,
            members: state
                .as_ref()
                .map(|state| {
                    state
                        .members
                        .iter()
                        .map(|member| person_of(&member.user_id))
                        .collect()
                })
                .unwrap_or_default(),
            left_out: state
                .as_ref()
                .map(|state| {
                    state
                        .left_out
                        .iter()
                        .map(|person| LeftOutView {
                            person: person_of(&person.user_id),
                            reason: person.reason,
                        })
                        .collect()
                })
                .unwrap_or_default(),
            is_turned_off: state.as_ref().is_some_and(|state| state.is_turned_off),
            problem: state.as_ref().and_then(|state| state.problem),
            problem_detail: state
                .as_ref()
                .and_then(|state| state.problem_detail.clone()),
            synced_at,
            checked_at: state
                .as_ref()
                .map(|state| state.checked_at.clone())
                .filter(|checked| !checked.is_empty()),
        }))
    }

    /// What the Connect form offers for a schedule (`getAvailable`). Slack:
    /// the workspace's user groups, each saying who is in it now and which
    /// schedules it follows already - for Slack installed for a whole
    /// Enterprise organization, the groups of the workspace `team_id` picks,
    /// else of the default one, with its workspaces to pick from. Microsoft
    /// Teams: the teams OneUptime's app is in and, once one is picked, its
    /// tags.
    pub async fn available(
        &self,
        workspace: GroupWorkspace,
        team_id: Option<&str>,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<Available, ManagerError> {
        let project_auth = self.connection(project_id, workspace).await?;

        let mut query = Map::new();
        query.insert("projectId".into(), json!(project_id.to_string()));
        query.insert("workspaceType".into(), json!(workspace.as_str()));
        let linked = self
            .find(
                WORKSPACE_USER_GROUP_TABLE,
                query,
                &["_id", "workspaceGroupId"],
                props,
                LIMIT_PER_PROJECT,
            )
            .await?;
        let mut links: Vec<(String, String, Vec<String>)> = Vec::new();
        for group in &linked {
            let Some(id) = row_id(group) else {
                continue;
            };
            let workspace_group_id = group
                .get("workspaceGroupId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let names = self.schedule_names_of(id, project_id, props).await?;
            links.push((workspace_group_id, id.to_string(), names));
        }
        let to_available = |workspace_group_id: String,
                            name: String,
                            handle: Option<String>,
                            user_count: Option<i64>,
                            is_turned_off: bool| {
            let link = links
                .iter()
                .find(|(linked_id, _, _)| *linked_id == workspace_group_id);
            AvailableGroup {
                workspace_group_id,
                name,
                handle,
                user_count,
                is_turned_off,
                workspace_user_group_id: link.map(|(_, id, _)| id.clone()),
                follows_schedule_names: link.map(|(_, _, names)| names.clone()).unwrap_or_default(),
            }
        };

        if workspace == GroupWorkspace::Slack {
            let slack_workspace = self
                .slack_workspace(project_id, &project_auth, team_id.unwrap_or_default())
                .await?;
            let groups = self
                .ask(
                    workspace,
                    self.engine
                        .slack()
                        .list(&project_auth.auth_token, &slack_workspace.team_id)
                        .await,
                    None,
                    None,
                )
                .await?;
            let mut available: Vec<AvailableGroup> = groups
                .into_iter()
                .map(|group: SlackUserGroupInfo| {
                    to_available(
                        group.id,
                        group.name,
                        Some(group.handle).filter(|handle| !handle.is_empty()),
                        group.user_count,
                        group.is_turned_off,
                    )
                })
                .collect();
            available.sort_by(|a, b| {
                locale_compare(
                    a.handle.as_deref().unwrap_or(&a.name),
                    b.handle.as_deref().unwrap_or(&b.name),
                )
            });
            return Ok(Available {
                groups: available,
                teams: slack_workspace.workspaces,
            });
        }

        let teams = installed_teams_of(&project_auth);
        let team_id = team_id.map(str::trim).unwrap_or_default();
        if team_id.is_empty() {
            return Ok(Available {
                groups: Vec::new(),
                teams,
            });
        }
        if !teams.iter().any(|team| team.team_id == team_id) {
            return Err(bad_data(self.team_gone_text().await));
        }
        let connection = project_auth.teams_connection(&project_id.to_string());
        let access_token = self.graph_token(&connection).await?;
        let tags = self
            .ask(
                workspace,
                self.engine.teams().list(&access_token, team_id).await,
                None,
                None,
            )
            .await?;
        let mut available: Vec<AvailableGroup> = tags
            .into_iter()
            .map(|tag: TagInfo| to_available(tag.id, tag.name, None, tag.member_count, false))
            .collect();
        available.sort_by(|a, b| locale_compare(&a.name, &b.name));
        Ok(Available {
            groups: available,
            teams,
        })
    }

    /// CONNECTING A GROUP TO A SCHEDULE (`connect`).
    ///
    /// The group is one the workspace has - picked by its id, or made now:
    /// a Slack user group with the name and handle typed, a Teams tag by
    /// its name in a team (the team's tag of that name when it has one). It
    /// then follows the schedule: the record that keeps it in step already
    /// gains the schedule, or a new record is made. It is looked at at once,
    /// and the card is answered with it as it is then.
    pub async fn connect(
        &self,
        request: &ConnectRequest,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<GroupView, ManagerError> {
        let Some(workspace) = request.workspace_type else {
            return Err(bad_data("Pick Slack or Microsoft Teams."));
        };
        let Some(schedule_id) = parse_object_id(&request.on_call_duty_policy_schedule_id) else {
            return Err(bad_data("Pick the on-call schedule to connect."));
        };
        let schedule = self
            .readable_schedule(schedule_id, project_id, props)
            .await?;
        let project_auth = self.connection(project_id, workspace).await?;
        let Some(table) = find_table(WORKSPACE_USER_GROUP_TABLE) else {
            return Err(ManagerError::NotFound(NOT_FOUND_GROUP_MESSAGE.to_string()));
        };
        let mut new_group = PgRow::new();
        new_group.insert("projectId".into(), json!(project_id.to_string()));
        new_group.insert("workspaceType".into(), json!(workspace.as_str()));
        new_group.insert(
            "onCallDutyPolicySchedules".into(),
            json!([schedule_id.to_string()]),
        );
        // Before the workspace is asked for anything: whether the person may change the group they
        // picked or, where it follows no schedule yet, add one that follows this schedule. A tag
        // found by the name they typed is asked about as its record is written.
        let picked_id = request.workspace_group_id.as_deref().unwrap_or_default();
        let followed = self.followed_group(project_id, workspace, picked_id);
        match followed.await? {
            Some(group) => self.assert_may_change(group, props).await?,
            None => {
                let service = self.engine.service();
                service
                    .check_caller_may_create(table, new_group.clone(), props)
                    .await?;
            }
        }
        let picked = match workspace {
            GroupWorkspace::Slack => {
                self.pick_slack_group(project_id, request, &project_auth)
                    .await?
            }
            GroupWorkspace::MicrosoftTeams => {
                self.pick_teams_tag(request, &project_auth, project_id, &schedule)
                    .await?
            }
        };

        let existing = self
            .followed_group(project_id, workspace, &picked.workspace_group_id)
            .await?;
        let group_id = match existing {
            Some(existing) => {
                if !self.schedule_ids(existing).await?.contains(&schedule_id) {
                    let follows = ListChange {
                        add: vec![schedule_id],
                        ..ListChange::default()
                    };
                    self.change_schedules(existing, follows, props).await?;
                }
                existing
            }
            None => {
                let mut data = new_group;
                data.insert("workspaceGroupId".into(), json!(picked.workspace_group_id));
                if let Some(team_id) = &picked.workspace_team_id {
                    data.insert("workspaceTeamId".into(), json!(team_id));
                }
                data.insert("name".into(), json!(picked.name));
                if let Some(handle) = &picked.handle {
                    data.insert("handle".into(), json!(handle));
                }
                let created = self
                    .engine
                    .service()
                    .create(table, data, props, Vec::new())
                    .await?;
                row_id(&created.record)
                    .ok_or_else(|| ManagerError::NotFound(NOT_FOUND_GROUP_MESSAGE.to_string()))?
            }
        };

        self.engine.sync_now(group_id).await;
        self.view(group_id, Some(schedule_id), project_id, props)
            .await?
            .ok_or_else(|| ManagerError::NotFound(NOT_FOUND_GROUP_MESSAGE.to_string()))
    }

    /// The record of a group of the workspace that follows schedules already, if it has one.
    async fn followed_group(
        &self,
        project_id: Uuid,
        workspace: GroupWorkspace,
        workspace_group_id: &str,
    ) -> Result<Option<Uuid>, ManagerError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "_id" FROM "WorkspaceUserGroup"
               WHERE "projectId" = $1 AND "workspaceType" = $2 AND "workspaceGroupId" = $3
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(workspace.as_str())
        .bind(workspace_group_id)
        .fetch_optional(self.engine.pool())
        .await
        .map_err(|err| DbError::Database(err.to_string()))?)
    }

    /// Whether the person may change the record `id`: a role limited to labels, or to what they
    /// own, reaches a group through the schedules it follows.
    async fn may_change(
        &self,
        table_name: &str,
        id: Uuid,
        props: &InteractionProps,
    ) -> Result<bool, ManagerError> {
        let Some(table) = find_table(table_name) else {
            return Ok(false);
        };
        let found = self
            .engine
            .service()
            .find_one_updatable_by_id(table, id, &Map::new(), props)
            .await?;
        Ok(found.is_some())
    }

    async fn assert_may_change(
        &self,
        group_id: Uuid,
        props: &InteractionProps,
    ) -> Result<(), ManagerError> {
        if !self
            .may_change(WORKSPACE_USER_GROUP_TABLE, group_id, props)
            .await?
        {
            return Err(group_of_others());
        }
        Ok(())
    }

    /// Writes which schedules a group follows, by the one it starts or stops following: what it
    /// follows besides, and everything else of it, stays. A write that reaches no group is
    /// refused.
    async fn change_schedules(
        &self,
        group_id: Uuid,
        change: ListChange,
        props: &InteractionProps,
    ) -> Result<(), ManagerError> {
        let Some(table) = find_table(WORKSPACE_USER_GROUP_TABLE) else {
            return Err(ManagerError::NotFound(NOT_FOUND_GROUP_MESSAGE.to_string()));
        };
        let changes = ListChanges::from([("onCallDutyPolicySchedules".to_string(), change)]);
        let service = self.engine.service();
        let written = service
            .update_one_by_id(table, group_id, PgRow::new(), Some(changes), props)
            .await?;
        if written == 0 {
            return Err(group_of_others());
        }
        Ok(())
    }

    /// A group stops following a schedule (`disconnect`). One that follows
    /// no other is no longer kept in step: OneUptime forgets it, and leaves
    /// it in the workspace as it is.
    pub async fn disconnect(
        &self,
        group_id: Uuid,
        schedule_id: Uuid,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<(), ManagerError> {
        self.readable_group(group_id, project_id, props).await?;
        let schedule_ids = self.schedule_ids(group_id).await?;
        if !schedule_ids.contains(&schedule_id) {
            return Ok(());
        }
        if schedule_ids.len() > 1 {
            let stops = ListChange {
                remove: vec![schedule_id],
                ..ListChange::default()
            };
            // A schedule they may change is theirs to take out, also where only other teams'
            // schedules stay and the group is out of their reach from then on. So OneUptime writes
            // it for them, recorded as theirs.
            let is_theirs = self
                .may_change(WORKSPACE_USER_GROUP_TABLE, group_id, props)
                .await?
                && self
                    .may_change("OnCallDutyPolicySchedule", schedule_id, props)
                    .await?;
            let for_them = is_theirs.then(|| props.on_behalf_of());
            let props = for_them.as_ref().unwrap_or(props);
            return self.change_schedules(group_id, stops, props).await;
        }
        let Some(table) = find_table(WORKSPACE_USER_GROUP_TABLE) else {
            return Err(ManagerError::NotFound(NOT_FOUND_GROUP_MESSAGE.to_string()));
        };
        let mut query = Map::new();
        query.insert("_id".into(), json!(group_id.to_string()));
        query.insert("projectId".into(), json!(project_id.to_string()));
        let mut delete_by = DeleteBy::new(query, props.clone());
        delete_by.limit = 1;
        if self.engine.service().delete_by(table, delete_by).await? == 0 {
            return Err(group_of_others());
        }
        Ok(())
    }

    /// Try again: the group looked at now, for someone who may change it
    /// (`syncAgain`).
    pub async fn sync_again(
        &self,
        group_id: Uuid,
        schedule_id: Option<Uuid>,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<GroupView, ManagerError> {
        self.readable_group(group_id, project_id, props).await?;
        self.assert_may_change(group_id, props).await?;
        self.engine.sync_now(group_id).await;
        self.view(group_id, schedule_id, project_id, props)
            .await?
            .ok_or_else(|| ManagerError::NotFound(NOT_FOUND_GROUP_MESSAGE.to_string()))
    }

    /// The words for a refusal of the workspace while connecting, for the
    /// person at the form: what it means and what to do
    /// (`getConnectErrorText`).
    pub fn connect_error_text(
        workspace: GroupWorkspace,
        error: &UserGroupError,
        handle: Option<&str>,
        name: Option<&str>,
        product_name: &str,
    ) -> String {
        let display = workspace.display_name();
        let detail = error.detail.as_deref().unwrap_or_default();
        if workspace == GroupWorkspace::Slack {
            match detail {
                "handle_already_exists" => {
                    return format!(
                        "Slack already uses @{} for a person, a channel or another user group. Pick another handle.",
                        handle.unwrap_or_default()
                    )
                }
                "name_already_exists" => {
                    return format!(
                        "Your Slack workspace has a user group called {} already. Pick it from the list, or choose another name.",
                        name.unwrap_or_default()
                    )
                }
                "bad_handle" | "forbidden_handle" => {
                    return format!(
                        "Slack doesn't accept @{} as a handle. Use lower-case letters, numbers and hyphens.",
                        handle.unwrap_or_default()
                    )
                }
                "name_too_long" => {
                    return "That name is too long for Slack. Choose a shorter one.".to_string()
                }
                _ => {}
            }
        }
        match error.problem {
            Problem::NotConnected => format!(
                "{display} is not connected to this project any more. Connect it again in Project Settings > Workspace > {display}."
            ),
            Problem::PaidPlanNeeded => {
                "User groups need a paid Slack plan. Upgrade your Slack workspace to use them.".to_string()
            }
            Problem::MissingScope => format!(
                "{product_name}'s Slack app isn't allowed to manage user groups yet. Reconnect Slack in Project Settings > Workspace > Slack to allow it."
            ),
            Problem::AdminsOnly => "Slack lets only workspace owners and admins manage user groups in your workspace. Ask a Slack admin to let everyone manage user groups (in Slack's admin settings, Permissions > User Groups), then try again.".to_string(),
            Problem::MissingPermission => format!(
                "{product_name} isn't allowed to manage tags in your Microsoft 365 organization yet. A Microsoft 365 admin can allow it with Grant Admin Consent, in Project Settings > Workspace > Microsoft Teams."
            ),
            Problem::TeamGone => team_gone_text(product_name),
            Problem::Gone => match workspace {
                GroupWorkspace::Slack => {
                    "This user group is not in your Slack workspace any more. Pick another one.".to_string()
                }
                GroupWorkspace::MicrosoftTeams => {
                    "This tag is not in the team any more. Pick another one.".to_string()
                }
            },
            Problem::Unavailable => format!("{display} didn't answer. Try again in a minute."),
            Problem::TurnedOffInWorkspace | Problem::Refused => {
                if detail.is_empty() {
                    format!("{display} refused the change.")
                } else {
                    format!("{display} refused: {detail}.")
                }
            }
        }
    }

    async fn team_gone_text(&self) -> String {
        team_gone_text(&self.engine.product_name().await)
    }

    /// A workspace's answer; a refusal comes back in words for the person
    /// (`askWorkspace`).
    async fn ask<T>(
        &self,
        workspace: GroupWorkspace,
        answer: Result<T, UserGroupError>,
        handle: Option<&str>,
        name: Option<&str>,
    ) -> Result<T, ManagerError> {
        match answer {
            Ok(answer) => Ok(answer),
            Err(error) => Err(bad_data(Self::connect_error_text(
                workspace,
                &error,
                handle,
                name,
                &self.engine.product_name().await,
            ))),
        }
    }

    /// A Slack user group to connect: the one picked, or a new one
    /// (`pickSlackGroup`).
    async fn pick_slack_group(
        &self,
        project_id: Uuid,
        request: &ConnectRequest,
        project_auth: &ProjectAuth,
    ) -> Result<Picked, ManagerError> {
        let auth_token = project_auth.auth_token.as_str();
        // The workspace the group is in: the project's own, or - for Slack
        // installed for a whole Enterprise organization - the one picked,
        // else the default one, which the group keeps.
        let slack_workspace = self
            .slack_workspace(
                project_id,
                project_auth,
                request.workspace_team_id.as_deref().unwrap_or_default(),
            )
            .await?;
        let team_id = slack_workspace.team_id.clone();
        let workspace_team_id =
            (slack_workspace.is_organization && !team_id.is_empty()).then(|| team_id.clone());
        let new_name = request
            .new_group_name
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_string();
        let new_handle =
            read_slack_user_group_handle(request.new_group_handle.as_deref().unwrap_or_default());

        let Some(workspace_group_id) = request
            .workspace_group_id
            .as_deref()
            .filter(|id| !id.is_empty())
        else {
            if new_name.is_empty() {
                return Err(bad_data("Give the new user group a name."));
            }
            if new_name.chars().count() > SLACK_USER_GROUP_NAME_MAX_LENGTH {
                return Err(bad_data(format!(
                    "A user group's name holds {SLACK_USER_GROUP_NAME_MAX_LENGTH} characters at most."
                )));
            }
            if !is_valid_slack_user_group_handle(&new_handle) {
                return Err(bad_data("Give the new user group a handle of lower-case letters, numbers and hyphens, such as payments-oncall."));
            }
            let description = slack_user_group_description(&self.engine.product_name().await);
            let created = self
                .ask(
                    GroupWorkspace::Slack,
                    self.engine
                        .slack()
                        .create(auth_token, &team_id, &new_name, &new_handle, &description)
                        .await,
                    Some(&new_handle),
                    Some(&new_name),
                )
                .await?;
            return Ok(Picked {
                workspace_group_id: created.id,
                workspace_team_id,
                name: if created.name.is_empty() {
                    new_name
                } else {
                    created.name
                },
                handle: Some(if created.handle.is_empty() {
                    new_handle
                } else {
                    created.handle
                }),
            });
        };

        let groups = self
            .ask(
                GroupWorkspace::Slack,
                self.engine.slack().list(auth_token, &team_id).await,
                None,
                None,
            )
            .await?;
        let Some(group) = groups
            .into_iter()
            .find(|group| group.id == workspace_group_id)
        else {
            return Err(bad_data(
                "This user group is not in your Slack workspace any more. Pick another one.",
            ));
        };
        // A group turned off in Slack is picked to be kept in step:
        // connecting it turns it back on, as the form says.
        if group.is_turned_off {
            self.ask(
                GroupWorkspace::Slack,
                self.engine
                    .slack()
                    .turn_on(auth_token, &team_id, &group.id)
                    .await,
                None,
                None,
            )
            .await?;
        }
        Ok(Picked {
            workspace_group_id: group.id,
            workspace_team_id,
            name: group.name,
            handle: Some(group.handle).filter(|handle| !handle.is_empty()),
        })
    }

    /// A Microsoft Teams tag to connect: the one picked, the team's tag of
    /// the name typed, or a new one made with the people on call now -
    /// Teams makes no empty tag (`pickTeamsTag`).
    async fn pick_teams_tag(
        &self,
        request: &ConnectRequest,
        project_auth: &ProjectAuth,
        project_id: Uuid,
        schedule: &ScheduleOnCall,
    ) -> Result<Picked, ManagerError> {
        let team_id = request
            .workspace_team_id
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_string();
        if team_id.is_empty() {
            return Err(bad_data("Pick the team the tag is in."));
        }
        if !installed_teams_of(project_auth)
            .iter()
            .any(|team| team.team_id == team_id)
        {
            return Err(bad_data(self.team_gone_text().await));
        }
        let connection = project_auth.teams_connection(&project_id.to_string());
        let access_token = self.graph_token(&connection).await?;
        let workspace = GroupWorkspace::MicrosoftTeams;
        let tags = self
            .ask(
                workspace,
                self.engine.teams().list(&access_token, &team_id).await,
                None,
                None,
            )
            .await?;

        if let Some(workspace_group_id) = request
            .workspace_group_id
            .as_deref()
            .filter(|id| !id.is_empty())
        {
            let Some(tag) = tags.into_iter().find(|tag| tag.id == workspace_group_id) else {
                return Err(bad_data(
                    "This tag is not in the team any more. Pick another one.",
                ));
            };
            return Ok(Picked {
                workspace_group_id: tag.id,
                workspace_team_id: Some(team_id),
                name: tag.name,
                handle: None,
            });
        }

        let tag_name = request
            .tag_name
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_string();
        if tag_name.is_empty() {
            return Err(bad_data("Give the tag a name."));
        }
        if tag_name.chars().count() > MICROSOFT_TEAMS_TAG_NAME_MAX_LENGTH {
            return Err(bad_data(format!(
                "A tag's name holds {MICROSOFT_TEAMS_TAG_NAME_MAX_LENGTH} characters at most."
            )));
        }
        if let Some(same_name) = tags
            .iter()
            .find(|tag| tag.name.trim().to_lowercase() == tag_name.to_lowercase())
        {
            return Ok(Picked {
                workspace_group_id: same_name.id.clone(),
                workspace_team_id: Some(team_id),
                name: same_name.name.clone(),
                handle: None,
            });
        }

        // A new tag starts with whoever from the team is on call now.
        let mut first_member: Option<String> = None;
        if schedule.current_user_id.is_some() {
            let people = self
                .engine
                .people_on_call(
                    &project_id.to_string(),
                    workspace,
                    std::slice::from_ref(schedule),
                )
                .await?;
            let roster = self
                .ask(
                    workspace,
                    self.engine
                        .teams()
                        .team_roster(&connection, &team_id)
                        .await
                        .map_err(|_| UserGroupError::new(Problem::Unavailable)),
                    None,
                    None,
                )
                .await?;
            if let Some(roster) = roster {
                first_member = people.iter().find_map(|person| {
                    super::teams::find_person(&roster, person)
                        .map(|member| member.aad_object_id.clone())
                });
            }
        }
        let Some(first_member) = first_member else {
            return Err(bad_data("Microsoft Teams can't create an empty tag, and nobody on call in this schedule right now is in this team. Name a tag the team already has, or try again once somebody from the team is on call."));
        };
        let product_name = self.engine.product_name().await;
        let made = self
            .ask(
                workspace,
                self.engine
                    .teams()
                    .create(
                        &access_token,
                        &team_id,
                        &tag_name,
                        &[first_member],
                        &product_name,
                    )
                    .await,
                None,
                None,
            )
            .await?;
        Ok(Picked {
            workspace_group_id: made.id,
            workspace_team_id: Some(team_id),
            name: if made.name.is_empty() {
                tag_name
            } else {
                made.name
            },
            handle: None,
        })
    }

    /// Records of `table_name` read with the person's own permissions.
    async fn find(
        &self,
        table_name: &str,
        query: Map<String, Value>,
        columns: &[&str],
        props: &InteractionProps,
        limit: u32,
    ) -> Result<Vec<PgRow>, ManagerError> {
        let Some(table) = find_table(table_name) else {
            return Ok(Vec::new());
        };
        let select: Map<String, Value> = columns
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        Ok(self
            .engine
            .service()
            .find_by(table, query, Some(&select), None, 0, limit, props, false)
            .await?
            .rows)
    }

    /// The schedule, as the person may read it; refused like a missing one
    /// (`getReadableSchedule`).
    async fn readable_schedule(
        &self,
        schedule_id: Uuid,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<ScheduleOnCall, ManagerError> {
        let mut query = Map::new();
        query.insert("_id".into(), json!(schedule_id.to_string()));
        query.insert("projectId".into(), json!(project_id.to_string()));
        self.find(
            "OnCallDutyPolicySchedule",
            query,
            &["_id", "name", "projectId", "currentUserIdOnRoster"],
            props,
            1,
        )
        .await?
        .first()
        .and_then(schedule_of)
        .ok_or_else(|| ManagerError::NotFound(NOT_FOUND_SCHEDULE_MESSAGE.to_string()))
    }

    /// The group, as the person may read it; refused like a missing one
    /// (`getReadableGroup`).
    async fn readable_group(
        &self,
        group_id: Uuid,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<(), ManagerError> {
        let mut query = Map::new();
        query.insert("_id".into(), json!(group_id.to_string()));
        query.insert("projectId".into(), json!(project_id.to_string()));
        if self
            .find(WORKSPACE_USER_GROUP_TABLE, query, &["_id"], props, 1)
            .await?
            .is_empty()
        {
            return Err(ManagerError::NotFound(NOT_FOUND_GROUP_MESSAGE.to_string()));
        }
        Ok(())
    }

    /// Every schedule a group follows, read as OneUptime (`getScheduleIds`).
    async fn schedule_ids(&self, group_id: Uuid) -> Result<Vec<Uuid>, ManagerError> {
        Ok(sqlx::query_scalar(
            r#"SELECT j."onCallDutyPolicyScheduleId"
               FROM "WorkspaceUserGroupOnCallDutyPolicySchedule" AS j
               JOIN "OnCallDutyPolicySchedule" AS s ON s."_id" = j."onCallDutyPolicyScheduleId"
               WHERE j."workspaceUserGroupId" = $1 AND s."deletedAt" IS NULL"#,
        )
        .bind(group_id)
        .fetch_all(self.engine.pool())
        .await
        .map_err(|err| DbError::Database(err.to_string()))?)
    }

    /// The names of the schedules a group follows that the person may read,
    /// sorted as JavaScript's `sort()` sorts them.
    async fn schedule_names_of(
        &self,
        group_id: Uuid,
        project_id: Uuid,
        props: &InteractionProps,
    ) -> Result<Vec<String>, ManagerError> {
        let ids: Vec<String> = self
            .schedule_ids(group_id)
            .await?
            .iter()
            .map(Uuid::to_string)
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut query = Map::new();
        query.insert("_id".into(), json!({ "_type": "Includes", "value": ids }));
        query.insert("projectId".into(), json!(project_id.to_string()));
        let mut names: Vec<String> = self
            .find(
                "OnCallDutyPolicySchedule",
                query,
                &["_id", "name"],
                props,
                LIMIT_PER_PROJECT,
            )
            .await?
            .iter()
            .filter_map(|row| row.get("name").and_then(Value::as_str))
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
        names.sort();
        Ok(names)
    }

    /// The project's connection to a workspace, or the words to connect it
    /// (`getConnection`).
    async fn connection(
        &self,
        project_id: Uuid,
        workspace: GroupWorkspace,
    ) -> Result<ProjectAuth, ManagerError> {
        self.engine
            .project_auth(&project_id.to_string(), workspace)
            .await?
            .filter(|auth| !auth.auth_token.is_empty())
            .ok_or_else(|| {
                let display = workspace.display_name();
                bad_data(format!(
                    "{display} is not connected to this project. Connect it in Project Settings > Workspace > {display} first."
                ))
            })
    }

    /// A Microsoft Graph token for the project's tenant (`getGraphToken`).
    async fn graph_token(&self, connection: &TeamsConnection) -> Result<String, ManagerError> {
        match self.engine.teams().access_token(connection).await {
            Ok(token) => Ok(token),
            Err(error) => Err(bad_data(Self::connect_error_text(
                GroupWorkspace::MicrosoftTeams,
                &error,
                None,
                None,
                &self.engine.product_name().await,
            ))),
        }
    }

    /// The Slack workspace user groups are listed, made and kept in step in
    /// (`getSlackWorkspace`): the project's own - or, for Slack installed
    /// for a whole Enterprise organization, the one `team_id` picks, else
    /// the default one - with the organization's workspaces, to pick from.
    /// Stale workspaces (>10 min) are refreshed from Slack (`auth.teams.list`).
    /// A workspace picked that OneUptime is not added to is refused.
    async fn slack_workspace(
        &self,
        project_id: Uuid,
        project_auth: &ProjectAuth,
        team_id: &str,
    ) -> Result<SlackWorkspace, ManagerError> {
        let base_url = self.engine.slack().api_base_url();
        let slack_client = SlackClient::new(base_url, base_url.starts_with("https://slack.com/"));
        let Some(organization) = organization::get_of_connection(
            self.engine.pool(),
            &slack_client,
            project_id,
            &project_auth.workspace_project_id,
            &project_auth.auth_token,
            &project_auth.misc_data,
            false,
        )
        .await
        else {
            return Ok(SlackWorkspace {
                team_id: organization::workspace_id_for_calls(
                    &project_auth.misc_data,
                    &project_auth.workspace_project_id,
                ),
                is_organization: false,
                workspaces: Vec::new(),
            });
        };
        let workspaces: Vec<GroupTeam> = organization
            .workspaces
            .iter()
            .map(|workspace| GroupTeam {
                team_id: workspace.id.clone(),
                name: workspace.name.clone(),
            })
            .collect();
        let picked = team_id.trim();
        if !picked.is_empty()
            && !workspaces
                .iter()
                .any(|workspace| workspace.team_id == picked)
        {
            return Err(bad_data(format!(
                "{} is not added to this Slack workspace any more. Pick another workspace.",
                self.engine.product_name().await
            )));
        }
        Ok(SlackWorkspace {
            team_id: if picked.is_empty() {
                organization.default_workspace_id.unwrap_or_default()
            } else {
                picked.to_string()
            },
            is_organization: true,
            workspaces,
        })
    }

    /// The name of the Slack workspace a group of a whole Enterprise
    /// organization's installation is in (`getSlackWorkspaceName`); none for
    /// a group of one workspace's connection.
    async fn slack_workspace_name(
        &self,
        project_id: Uuid,
        team_id: &str,
    ) -> Result<Option<String>, ManagerError> {
        if team_id.is_empty() {
            return Ok(None);
        }
        let Some(auth) = self
            .engine
            .project_auth(&project_id.to_string(), GroupWorkspace::Slack)
            .await?
        else {
            return Ok(None);
        };
        Ok(
            organization::read_connection(&auth.misc_data, &auth.workspace_project_id)
                .map(|organization| organization::workspace_name(&organization, team_id)),
        )
    }

    /// The name of the team a tag is in (`getTeamName`).
    async fn team_name(
        &self,
        project_id: Uuid,
        team_id: &str,
    ) -> Result<Option<String>, ManagerError> {
        if team_id.is_empty() {
            return Ok(None);
        }
        let Some(auth) = self
            .engine
            .project_auth(&project_id.to_string(), GroupWorkspace::MicrosoftTeams)
            .await?
        else {
            return Ok(None);
        };
        let installed = installed_teams(&auth.misc_data)
            .into_iter()
            .find(|team| team.graph_team_id == team_id)
            .map(|team| team.name)
            .filter(|name| !name.is_empty());
        Ok(installed.or_else(|| available_team_name(&auth.misc_data, team_id)))
    }

    /// Names and email addresses of people (`getPeople`).
    async fn people(&self, user_ids: &[String]) -> Result<Vec<PersonView>, ManagerError> {
        let mut ids: Vec<Uuid> = Vec::new();
        for id in user_ids {
            if let Some(id) = parse_object_id(id) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(sqlx::query(
            r#"SELECT "_id", "name", "email" FROM "User" WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&ids)
        .fetch_all(self.engine.pool())
        .await
        .map_err(|err| DbError::Database(err.to_string()))?
        .into_iter()
        .filter_map(|row| {
            let text = |column: &str| {
                row.try_get::<Option<String>, _>(column)
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            };
            Some(PersonView {
                user_id: row.try_get::<Uuid, _>("_id").ok()?.to_string(),
                name: text("name"),
                email: text("email"),
            })
        })
        .collect())
    }
}

/// What the card says for a team OneUptime's app is not in.
fn team_gone_text(product_name: &str) -> String {
    format!("{product_name}'s app isn't in this team. Add it to the team in Microsoft Teams first, or pick another team.")
}

/// The teams OneUptime's app is in: where its bot can read who is in them
/// (`getInstalledTeams`), by name.
pub fn installed_teams_of(project_auth: &ProjectAuth) -> Vec<GroupTeam> {
    let mut teams: Vec<GroupTeam> = installed_teams(&project_auth.misc_data)
        .into_iter()
        .map(|team| GroupTeam {
            name: Some(team.name)
                .filter(|name| !name.is_empty())
                .or_else(|| available_team_name(&project_auth.misc_data, &team.graph_team_id))
                .unwrap_or_else(|| "Unnamed team".to_string()),
            team_id: team.graph_team_id,
        })
        .collect();
    teams.sort_by(|a, b| locale_compare(&a.name, &b.name));
    teams
}

/// `miscData.availableTeams[team_id].name`, when it names one.
fn available_team_name(misc_data: &Value, team_id: &str) -> Option<String> {
    misc_data
        .get("availableTeams")
        .and_then(|teams| teams.get(team_id))
        .and_then(|team| team.get("name"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// The record's id, as the service gives it.
fn row_id(row: &PgRow) -> Option<Uuid> {
    row.get("_id")
        .and_then(relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok())
}

/// A schedule as the service gives it.
fn schedule_of(row: &PgRow) -> Option<ScheduleOnCall> {
    Some(ScheduleOnCall {
        id: row_id(row)?.to_string(),
        name: row
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        current_user_id: row
            .get("currentUserIdOnRoster")
            .and_then(relation_id::read)
            .and_then(|id| Uuid::parse_str(&id).ok())
            .map(|id| id.to_string()),
    })
}

/// Node's `ObjectID.isValidUUID` of `value`, as an id.
pub fn parse_object_id(value: &str) -> Option<Uuid> {
    let is_hyphenated = value.len() == 36
        && value.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    is_hyphenated.then(|| Uuid::parse_str(value).ok()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_while_connecting_says_what_to_do() {
        let slack = GroupWorkspace::Slack;
        let teams = GroupWorkspace::MicrosoftTeams;
        let text = |workspace, problem, detail: Option<&str>| {
            let error = UserGroupError {
                problem,
                detail: detail.map(str::to_string),
                retry_after_seconds: None,
            };
            WorkspaceUserGroupManager::connect_error_text(
                workspace,
                &error,
                Some("payments-oncall"),
                Some("Payments on-call"),
                "OneUptime",
            )
        };
        assert_eq!(
            text(slack, Problem::Refused, Some("handle_already_exists")),
            "Slack already uses @payments-oncall for a person, a channel or another user group. Pick another handle."
        );
        assert_eq!(
            text(slack, Problem::Refused, Some("name_already_exists")),
            "Your Slack workspace has a user group called Payments on-call already. Pick it from the list, or choose another name."
        );
        assert_eq!(
            text(
                slack,
                Problem::PaidPlanNeeded,
                Some("plan_upgrade_required")
            ),
            "User groups need a paid Slack plan. Upgrade your Slack workspace to use them."
        );
        assert_eq!(
            text(teams, Problem::NotConnected, None),
            "Microsoft Teams is not connected to this project any more. Connect it again in Project Settings > Workspace > Microsoft Teams."
        );
        assert_eq!(
            text(teams, Problem::MissingPermission, None),
            "OneUptime isn't allowed to manage tags in your Microsoft 365 organization yet. A Microsoft 365 admin can allow it with Grant Admin Consent, in Project Settings > Workspace > Microsoft Teams."
        );
        assert_eq!(
            text(teams, Problem::Gone, None),
            "This tag is not in the team any more. Pick another one."
        );
        assert_eq!(
            text(slack, Problem::Unavailable, None),
            "Slack didn't answer. Try again in a minute."
        );
        assert_eq!(
            text(slack, Problem::Refused, Some("subteam_max_users_exceeded")),
            "Slack refused: subteam_max_users_exceeded."
        );
        assert_eq!(
            text(teams, Problem::Refused, None),
            "Microsoft Teams refused the change."
        );
        assert_eq!(
            text(teams, Problem::TeamGone, None),
            "OneUptime's app isn't in this team. Add it to the team in Microsoft Teams first, or pick another team."
        );
    }

    #[test]
    fn ids_are_read_as_node_reads_them() {
        assert!(parse_object_id("5a0dd5f6-1b4b-4e4e-9b8e-6f0e0f7a1c11").is_some());
        assert!(parse_object_id("5A0DD5F6-1B4B-4E4E-9B8E-6F0E0F7A1C11").is_some());
        assert!(parse_object_id("5a0dd5f61b4b4e4e9b8e6f0e0f7a1c11").is_none());
        assert!(parse_object_id("").is_none());
    }

    #[test]
    fn a_view_is_drawn_in_the_cards_shape() {
        let view = GroupView {
            workspace_user_group_id: "g".into(),
            workspace_type: "Slack",
            name: "Payments on-call".into(),
            handle: Some("payments-oncall".into()),
            team_name: None,
            schedules: vec![ScheduleView {
                schedule_id: "s".into(),
                name: "Primary".into(),
                on_call_now: None,
            }],
            members: vec![],
            left_out: vec![LeftOutView {
                person: PersonView {
                    user_id: "u".into(),
                    name: "Ana".into(),
                    email: "ana@acme.test".into(),
                },
                reason: LeftOutReason::Guest,
            }],
            is_turned_off: false,
            problem: None,
            problem_detail: None,
            synced_at: None,
            checked_at: None,
        };
        assert_eq!(
            serde_json::to_value(&view).unwrap_or_default(),
            json!({
                "workspaceUserGroupId": "g",
                "workspaceType": "Slack",
                "name": "Payments on-call",
                "handle": "payments-oncall",
                "teamName": null,
                "schedules": [{ "scheduleId": "s", "name": "Primary", "onCallNow": null }],
                "members": [],
                "leftOut": [{ "userId": "u", "name": "Ana", "email": "ana@acme.test", "reason": "Guest" }],
                "isTurnedOff": false,
                "problem": null,
                "problemDetail": null,
                "syncedAt": null,
                "checkedAt": null,
            })
        );
    }
}
