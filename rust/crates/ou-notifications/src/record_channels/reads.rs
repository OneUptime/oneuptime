//! What one message about a record, or one opening of its channels, reads on its way out, read
//! once: the project's connections, the rules for this kind of record and which of them it matches,
//! and the record with its channels (Node's `WorkspacePostReads`). All of it is read before
//! anything is posted: when a part cannot be read ([`Unread`]), nothing was.

use std::fmt::Display;

use chrono::Utc;
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMessage, WorkspaceRecord, WorkspaceRecordChannel, WorkspaceType,
};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::destination::{Destination, Place, Routing};
use super::record::{owner_ids_for, RecordFacts};
use super::rule::ChannelRule;
use crate::workspace_broken_state::PayloadRule;
use crate::workspace_connection::ProjectAuth;
use crate::workspace_user_groups::organization;

/// What a message goes by could not be read, so for now it cannot be posted. That is no answer:
/// whoever asked for it tries it again.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("OneUptime could not read {what}: {error}")]
pub(crate) struct Unread {
    what: &'static str,
    error: String,
}

/// What a message goes by, as [`Unread`] names it.
pub(crate) const CONNECTIONS: &str = "the project's connections to its chats";
pub(crate) const PROJECT: &str = "the project";
pub(crate) const RULES: &str = "the project's notification rules";
pub(crate) const RECORD: &str = "what the message is about";
pub(crate) const WAITING: &str = "which messages come before it";
pub(crate) const PEOPLE: &str = "the people to invite to its channels";
pub(crate) const VIDEO_CALLS: &str = "the video calls it has";

impl Unread {
    /// `what` could not be read, for the error it is given.
    pub(crate) fn of<E: Display>(what: &'static str) -> impl FnOnce(E) -> Self {
        move |error| Self {
            what,
            error: error.to_string(),
        }
    }

    /// Why a message was not sent, for whoever reads the project's Notification Logs.
    pub(crate) fn for_people(&self) -> String {
        format!(
            "OneUptime could not read {}, so this message was not sent.",
            self.what
        )
    }
}

impl From<sqlx::Error> for Unread {
    fn from(error: sqlx::Error) -> Self {
        Self::of("what it posted before")(error)
    }
}

/// The project's rules for a kind of record, in every workspace, the oldest first.
pub(crate) async fn rules_for(
    pool: &PgPool,
    project_id: Uuid,
    event_type: WorkspaceEventType,
) -> Result<Vec<ChannelRule>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "workspaceType", "notificationRule",
                  "brokenSince" IS NOT NULL AS "isBroken"
           FROM "WorkspaceNotificationRule"
           WHERE "projectId" = $1 AND "eventType" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt", "_id""#,
    )
    .bind(project_id)
    .bind(event_type.as_str())
    .fetch_all(pool)
    .await?;
    rows.iter()
        .filter_map(|row| {
            let workspace = row.try_get::<String, _>("workspaceType").ok()?;
            let workspace_type = WorkspaceType::from_value(&workspace)?;
            Some((|| {
                Ok(ChannelRule {
                    id: row.try_get::<Uuid, _>("_id")?.to_string(),
                    name: row.try_get("name")?,
                    workspace_type,
                    event_type,
                    json: row
                        .try_get::<Option<Value>, _>("notificationRule")?
                        .unwrap_or(Value::Null),
                    is_broken: row.try_get::<Option<bool>, _>("isBroken")?.unwrap_or(false),
                })
            })())
        })
        .collect()
}

/// A project's connection to a workspace.
#[derive(Debug, Clone)]
pub(crate) struct Connection {
    pub(crate) workspace_type: WorkspaceType,
    pub(crate) auth: ProjectAuth,
}

impl Connection {
    /// The team a channel of this connection is in, from the team a rule or a channel names: the
    /// project's default one when it names none. A project connected to one Slack workspace, or to
    /// Matrix, has none to tell apart.
    pub(crate) fn team_of(&self, team: Option<&str>) -> Option<String> {
        let team = team.map(str::trim).filter(|team| !team.is_empty());
        match self.workspace_type {
            WorkspaceType::Slack => {
                let organization = organization::read_connection(
                    &self.auth.misc_data,
                    &self.auth.workspace_project_id,
                )?;
                team.map(str::to_owned)
                    .or(organization.default_workspace_id)
            }
            WorkspaceType::Mattermost => team
                .map(str::to_owned)
                .or_else(|| self.auth.mattermost_credentials()?.2),
            WorkspaceType::MicrosoftTeams => team.map(str::to_owned).or_else(|| {
                self.auth
                    .misc_data
                    .get("teamId")
                    .and_then(Value::as_str)
                    .filter(|team| !team.is_empty())
                    .map(str::to_owned)
            }),
            WorkspaceType::Matrix => None,
        }
    }
}

impl Connection {
    /// The team a post is made in. A Microsoft Teams channel is always in one; elsewhere a channel
    /// is found without it.
    pub(crate) fn team_to_post_in(&self, team: Option<&str>) -> Option<String> {
        if self.workspace_type == WorkspaceType::MicrosoftTeams {
            self.team_of(team)
        } else {
            team.map(str::to_owned)
        }
    }
}

/// What was read of a record and its project.
#[derive(Debug, Clone)]
pub(crate) struct Reads {
    pub(crate) record: WorkspaceRecord,
    pub(crate) facts: RecordFacts,
    pub(crate) connections: Vec<Connection>,
    /// The project's rules for this kind of record, in the workspaces it is connected to.
    pub(crate) rules: Vec<ChannelRule>,
    /// Which of `rules` the record matches now, by their place.
    matching: Vec<usize>,
}

impl Reads {
    /// What the record and its project are now. None when the record is gone.
    pub(crate) async fn read(
        pool: &PgPool,
        record: &WorkspaceRecord,
        connections: Vec<Connection>,
    ) -> Result<Option<Self>, Unread> {
        let Ok(project_id) = Uuid::try_parse(&record.project_id) else {
            return Ok(None);
        };
        let mut rules = rules_for(pool, project_id, record.event_type)
            .await
            .map_err(Unread::of(RULES))?;
        rules.retain(|rule| {
            connections
                .iter()
                .any(|connection| connection.workspace_type == rule.workspace_type)
        });
        let facts = RecordFacts::read(pool, record).await;
        let Some(facts) = facts.map_err(Unread::of(RECORD))? else {
            return Ok(None);
        };
        let owners = owner_ids_for(pool, record, &rules)
            .await
            .map_err(Unread::of(RECORD))?;
        let values = facts.values(record, owners);
        let matching = rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| rule.matches(&values))
            .map(|(at, _)| at)
            .collect();
        Ok(Some(Self {
            record: record.clone(),
            facts,
            connections,
            rules,
            matching,
        }))
    }

    /// The same with the channels opened for the record since.
    pub(crate) fn with_channels(mut self, channels: Vec<WorkspaceRecordChannel>) -> Self {
        self.facts.hold(channels);
        self
    }

    /// The rules the record matches now.
    pub(crate) fn matching(&self) -> Vec<&ChannelRule> {
        self.matching
            .iter()
            .filter_map(|at| self.rules.get(*at))
            .collect()
    }

    pub(crate) fn connection(&self, workspace: WorkspaceType) -> Option<&Connection> {
        self.connections
            .iter()
            .find(|connection| connection.workspace_type == workspace)
    }

    /// Whether a rule that starts to match the record may open a channel for it: its own channels
    /// were set up, and it is not over (`mayOpenChannelsLaterFor`).
    pub(crate) fn may_open_channels_later(&self) -> bool {
        self.facts.is_set_up(Utc::now()) && !self.facts.is_over
    }

    /// The rules whose existing channel `place` is, for a post there to be written down on them
    /// (`WorkspaceRuleChannel.notificationRules`, #12939): only a channel a rule names by its name
    /// carries them - not one OneUptime opened for the record, not a chat.
    pub(crate) fn payload_rules(&self, place: &Destination) -> Vec<PayloadRule> {
        if !matches!(place.place, Place::ChannelName(_)) {
            return Vec::new();
        }
        place
            .rule_ids
            .iter()
            .filter_map(|id| {
                let rule = self.rules.iter().find(|rule| &rule.id == id)?;
                Some(PayloadRule {
                    id: Uuid::try_parse(&rule.id).ok()?,
                    is_broken: rule.is_broken,
                })
            })
            .collect()
    }

    /// Where `message` goes, in the workspaces the project is connected to, with the channels the
    /// record holds now.
    pub(crate) fn destinations(
        &self,
        message: &WorkspaceMessage,
        channels: &[WorkspaceRecordChannel],
    ) -> Vec<Destination> {
        let matching = self.matching();
        let connected: Vec<WorkspaceRecordChannel> = channels
            .iter()
            .filter(|channel| self.connection(channel.workspace_type).is_some())
            .cloned()
            .collect();
        Routing {
            event_type: self.record.event_type,
            rules: &self.rules,
            matching: &matching,
            channels: &connected,
            team_of: &|workspace, team| match self.connection(workspace) {
                Some(connection) if workspace != WorkspaceType::MicrosoftTeams => {
                    connection.team_of(team)
                }
                _ => team.map(str::to_owned),
            },
        }
        .destinations(message)
    }
}
