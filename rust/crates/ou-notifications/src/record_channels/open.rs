//! Opening the channels a record's rules ask for (Node's `WorkspaceNotificationRuleService
//! .createChannelsAndInviteUsersToChannelsBasedOnRules`, `createChannelsForRulesThatNowMatch` and
//! `createChannelsBasedOnRules`).
//!
//! A channel is opened the first time the record matches a rule that asks for one: when the record
//! is created, or later, when it is acknowledged or its severity is raised to the one the rule
//! names. The channels are kept on the record before anybody is invited, so whoever joins the
//! record meanwhile is invited by their own hook. A record set up without a channel holds an empty
//! list: that is how a later change knows its setup ran.

use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, OnCallInChannel, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceRecord, WorkspaceRecordChannel, WorkspaceType,
};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_runtime::again::until_it_works;
use uuid::Uuid;

use super::channel_name::{channel_name, name_key, ChannelNameParts, MAX_NAME_ATTEMPTS};
use super::log::{self, Action, Entry};
use super::owed::Owed;
use super::people::{add_on_call, invited_by, members_among, on_call_in};
use super::reads::{Connection, Reads, Unread};
use super::record::{dashboard_link, store_channels, RecordFacts};
use super::rule::{is_channel_of_rule, ChannelRule};
use super::RecordChannels;

/// A channel rules ask for: rules that ask for one name in one team share it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Asked {
    name: String,
    team_id: Option<String>,
    prefix: String,
    rule_ids: Vec<String>,
}

/// The channels `rules` ask for in a workspace, each with every rule that does, the first first.
fn asked_for(
    connection: &Connection,
    rules: &[&ChannelRule],
    parts: &ChannelNameParts,
) -> Vec<Asked> {
    let workspace = connection.workspace_type;
    let mut asked: Vec<Asked> = Vec::new();
    for rule in rules {
        let name = channel_name(workspace, rule.prefix(), parts, 1);
        let team_id = connection.team_of(rule.team_to_create_in());
        let same = asked.iter_mut().find(|known| {
            known.team_id == team_id
                && name_key(workspace, &known.name) == name_key(workspace, &name)
        });
        match same {
            Some(known) => {
                if !known.rule_ids.contains(&rule.id) {
                    known.rule_ids.push(rule.id.clone());
                }
            }
            None => asked.push(Asked {
                name,
                team_id,
                prefix: rule.prefix().to_string(),
                rule_ids: vec![rule.id.clone()],
            }),
        }
    }
    asked
}

/// Whether a record has a rule's channel already: one opened for the rule, or one by the name it
/// asks for, shared with another rule before each channel named all of its rules
/// (`getRulesWithoutTheirChannel`).
fn has_channel_of(
    connection: &Connection,
    rule: &ChannelRule,
    channels: &[WorkspaceRecordChannel],
    parts: &ChannelNameParts,
) -> bool {
    let workspace = connection.workspace_type;
    let name = name_key(workspace, &channel_name(workspace, rule.prefix(), parts, 1));
    let team_id = connection.team_of(rule.team_to_create_in());
    channels
        .iter()
        .filter(|channel| channel.workspace_type == workspace)
        .any(|channel| {
            is_channel_of_rule(channel, &rule.id)
                || (name_key(workspace, &channel.name) == name
                    && connection.team_of(channel.team_id.as_deref()) == team_id)
        })
}

/// How the channels are opened.
#[derive(Debug, Clone, Copy)]
struct Opening<'a> {
    parts: &'a ChannelNameParts,
    is_private: bool,
    /// For rules that match the record only now: each channel says what it is for.
    is_later: bool,
}

/// What opening channels in one workspace came to.
#[derive(Debug, Default)]
struct Opened {
    channels: Vec<WorkspaceRecordChannel>,
    members_not_added: Vec<ChannelMembersNotAdded>,
}

/// What a record is called in the first message of a channel opened for it later
/// (`LATER_CHANNEL_RECORD_WORDS`).
fn record_word(record: &WorkspaceRecord) -> &'static str {
    use ou_db_pg::workspace_messaging::WorkspaceEventType as Kind;
    match record.event_type {
        Kind::Incident => "incident",
        Kind::Alert => "alert",
        Kind::IncidentEpisode => "incident episode",
        Kind::AlertEpisode => "alert episode",
        Kind::ScheduledMaintenance => "maintenance event",
        Kind::Monitor => "monitor",
        Kind::OnCallDutyPolicy => "on-call policy",
        Kind::SecurityCase => "security case",
        Kind::SecurityHunt => "hunt",
        Kind::ServiceLevelObjective => "SLO",
    }
}

impl RecordChannels {
    /// Opens the channels of `asked` in a workspace. One the workspace refuses is logged against
    /// the record, and the others are still opened.
    async fn create(
        &self,
        record: &WorkspaceRecord,
        connection: &Connection,
        asked: Vec<Asked>,
        opening: Opening<'_>,
    ) -> Vec<WorkspaceRecordChannel> {
        let workspace = connection.workspace_type;
        let mut opened = Vec::new();
        for channel in asked {
            let mut attempt = 1;
            let created = loop {
                let name = if attempt == 1 {
                    channel.name.clone()
                } else {
                    channel_name(workspace, &channel.prefix, opening.parts, attempt)
                };
                let created = self
                    .create_channel(
                        &record.project_id,
                        connection,
                        &name,
                        opening.is_private,
                        channel.team_id.as_deref(),
                    )
                    .await;
                match created {
                    // Somebody has the name already, maybe an archived channel: the next one.
                    Err(refused) if refused.is_name_taken && attempt < MAX_NAME_ATTEMPTS => {
                        attempt += 1;
                    }
                    other => break other,
                }
            };
            match created {
                Ok(mut created) => {
                    created.notification_rule_ids = channel.rule_ids;
                    log::write(
                        &self.pool,
                        Entry::new(
                            record,
                            workspace,
                            Action::CreateChannel,
                            &created.id,
                            &created.name,
                        ),
                    )
                    .await;
                    opened.push(created);
                }
                Err(refused) => {
                    tracing::error!(
                        record_id = %record.id,
                        workspace = workspace.as_str(),
                        channel = %channel.name,
                        reason = %refused.reason,
                        "a record's channel was not created"
                    );
                    let mut entry =
                        Entry::new(record, workspace, Action::CreateChannel, "", &channel.name);
                    entry.error = Some(&refused.reason);
                    log::write(&self.pool, entry).await;
                }
            }
        }
        opened
    }

    /// Opens the channels `rules` ask for in one workspace, keeps them on the record beside
    /// `held`, gives them their topic and invites the rules' people.
    async fn open_in(
        &self,
        reads: &Reads,
        connection: &Connection,
        rules: &[&ChannelRule],
        opening: Opening<'_>,
        held: &[WorkspaceRecordChannel],
    ) -> Opened {
        let record = &reads.record;
        let asked = asked_for(connection, rules, opening.parts);
        let channels = self.create(record, connection, asked, opening).await;
        if channels.is_empty() {
            return Opened::default();
        }
        let all: Vec<WorkspaceRecordChannel> =
            held.iter().chain(channels.iter()).cloned().collect();
        let kept = until_it_works("keeping a record's new channels on it", || {
            store_channels(&self.pool, record, &all)
        });
        if let Err(error) = kept.await {
            // Its people are still invited to the channels just opened.
            tracing::error!(
                record_id = %record.id,
                error = %error,
                "a record's new channels could not be kept on it"
            );
        }
        self.set_topic_on_new(reads, connection, &channels).await;
        if opening.is_later {
            self.introduce_later(reads, &channels, rules).await;
        }
        let mut members_not_added = Vec::new();
        for rule in rules {
            let of_rule: Vec<WorkspaceRecordChannel> = channels
                .iter()
                .filter(|channel| is_channel_of_rule(channel, &rule.id))
                .cloned()
                .collect();
            if of_rule.is_empty() {
                continue;
            }
            let people = invited_by(&self.pool, record, rule).await;
            let not_found = self.invite(record, connection, &of_rule, &people).await;
            if !not_found.is_empty() {
                members_not_added.push(ChannelMembersNotAdded::new(
                    connection.workspace_type,
                    of_rule,
                    not_found.iter().map(Uuid::to_string).collect(),
                ));
            }
        }
        if connection.workspace_type == WorkspaceType::MicrosoftTeams {
            members_not_added.extend(self.on_call_to_mention(record, rules, &channels).await);
        }
        Opened {
            channels,
            members_not_added,
        }
    }

    /// Whoever is on call in the schedules of the rules that opened each channel, to be mentioned
    /// there: Microsoft Teams adds nobody to a channel.
    async fn on_call_to_mention(
        &self,
        record: &WorkspaceRecord,
        rules: &[&ChannelRule],
        channels: &[WorkspaceRecordChannel],
    ) -> Vec<ChannelMembersNotAdded> {
        let Ok(project_id) = Uuid::try_parse(&record.project_id) else {
            return Vec::new();
        };
        let mut to_mention = Vec::new();
        for channel in channels {
            let read = async {
                let mut people = Vec::new();
                for rule in rules
                    .iter()
                    .filter(|rule| is_channel_of_rule(channel, &rule.id))
                {
                    let on_call =
                        on_call_in(&self.pool, project_id, &rule.invited_schedules()).await?;
                    for (person, schedules) in on_call {
                        add_on_call(&mut people, person, schedules);
                    }
                }
                let ids: Vec<Uuid> = people.iter().map(|(person, _)| *person).collect();
                let members = members_among(&self.pool, project_id, &ids).await?;
                people.retain(|(person, _)| members.contains(person));
                Ok::<_, sqlx::Error>(people)
            };
            match read.await {
                Ok(people) if people.is_empty() => {}
                Ok(people) => {
                    let mut members = ChannelMembersNotAdded::new(
                        channel.workspace_type,
                        vec![channel.clone()],
                        Vec::new(),
                    );
                    members.on_call = people
                        .into_iter()
                        .map(|(person, schedules)| OnCallInChannel {
                            user_id: person.to_string(),
                            schedules,
                        })
                        .collect();
                    to_mention.push(members);
                }
                Err(error) => tracing::error!(
                    record_id = %record.id,
                    error = %error,
                    "who is on call could not be read to mention them in a new channel"
                ),
            }
        }
        to_mention
    }

    /// Opens a new record's channels, in every workspace the project is connected to. A record set
    /// up already is left as it is: what its channels lack is opened with its next message.
    pub(crate) async fn open(
        &self,
        reads: &Reads,
        name: &WorkspaceChannelNameSource,
        is_private: bool,
    ) -> WorkspaceChannelsCreated {
        let record = &reads.record;
        if !record.event_type.has_record_channels() || reads.facts.held_channels().is_some() {
            return WorkspaceChannelsCreated::default();
        }
        let parts = ChannelNameParts::of(record.event_type, name);
        let mut opened = Opened::default();
        for connection in &reads.connections {
            let rules: Vec<&ChannelRule> = reads
                .matching()
                .into_iter()
                .filter(|rule| {
                    rule.workspace_type == connection.workspace_type && rule.creates_channel()
                })
                .collect();
            let opening = Opening {
                parts: &parts,
                is_private,
                is_later: false,
            };
            let mut in_workspace = self
                .open_in(reads, connection, &rules, opening, &opened.channels)
                .await;
            opened.channels.append(&mut in_workspace.channels);
            opened
                .members_not_added
                .append(&mut in_workspace.members_not_added);
        }
        if opened.channels.is_empty() {
            let kept = until_it_works("keeping that a record has no channels", || {
                store_channels(&self.pool, record, &[])
            });
            if let Err(error) = kept.await {
                tracing::error!(
                    record_id = %record.id,
                    error = %error,
                    "that a record was set up without a channel could not be kept on it"
                );
            }
        }
        WorkspaceChannelsCreated::new(opened.channels, opened.members_not_added)
    }

    /// Opens the channels of the rules that match a record only now, before a message about what
    /// changed is posted: it is posted there too. Never for a record still setting up its own
    /// channels, or one that is over, nor for a channel its workspace refused for it before.
    ///
    /// When the record's channel lock cannot be acquired in time, logs what happened to both the
    /// server log and Notification Logs and queues [`Owed::OpenChannels`] on `WorkspacePostsOwed`
    /// so the record is retried until its channels are opened (#21687).
    pub(crate) async fn open_for_rules_that_now_match(
        &self,
        reads: &Reads,
    ) -> Vec<WorkspaceRecordChannel> {
        match self.try_open_for_rules_that_now_match(reads).await {
            Ok(channels) => channels,
            Err(why) => {
                self.owe(
                    &Owed::OpenChannels {
                        record: reads.record.clone(),
                    },
                    &why,
                );
                Vec::new()
            }
        }
    }

    /// Retries opening channels for rules that now match `record` from `WorkspacePostsOwed`
    /// (#21687).
    pub(super) async fn open_for_rules_that_now_match_now(
        &self,
        record: &WorkspaceRecord,
    ) -> Result<(), Unread> {
        let Some(reads) = self.read(record).await? else {
            return Ok(());
        };
        self.try_open_for_rules_that_now_match(&reads)
            .await
            .map(|_| ())
    }

    async fn try_open_for_rules_that_now_match(
        &self,
        reads: &Reads,
    ) -> Result<Vec<WorkspaceRecordChannel>, Unread> {
        let record = &reads.record;
        if !record.event_type.has_record_channels() || !reads.may_open_channels_later() {
            return Ok(Vec::new());
        }
        let parts = ChannelNameParts::of(record.event_type, &reads.facts.name_source());
        let lacking = |channels: &[WorkspaceRecordChannel]| {
            reads
                .matching()
                .into_iter()
                .filter(|rule| rule.creates_channel())
                .filter(|rule| {
                    reads
                        .connection(rule.workspace_type)
                        .is_some_and(|connection| {
                            !has_channel_of(connection, rule, channels, &parts)
                        })
                })
                .collect::<Vec<&ChannelRule>>()
        };
        let lacking_before = lacking(reads.facts.channels());
        if lacking_before.is_empty() {
            return Ok(Vec::new());
        }
        // Under the record's lock: another change may have opened them meanwhile.
        let Some(lock) = self.lock_for_project(&record.project_id, &record.id).await else {
            tracing::warn!(
                record_id = %record.id,
                project_id = %record.project_id,
                lacking_rules = lacking_before.len(),
                "timed out waiting for record channel lock; queuing channel creation retry"
            );
            let mut logged: Vec<(WorkspaceType, String)> = Vec::new();
            for rule in &lacking_before {
                let name = channel_name(rule.workspace_type, rule.prefix(), &parts, 1);
                let key = (rule.workspace_type, name.clone());
                if logged.contains(&key) {
                    continue;
                }
                logged.push(key);
                let mut entry = Entry::new(
                    record,
                    rule.workspace_type,
                    Action::CreateChannel,
                    "",
                    &name,
                );
                entry.error = Some(log::CHANNEL_OPEN_DEFERRED_STATUS_MESSAGE);
                log::write(&self.pool, entry).await;
            }
            return Err(Unread::of("a record's channels")(
                "another change held this record's channel lock for too long",
            ));
        };
        let now = match RecordFacts::read(&self.pool, record).await {
            Ok(Some(facts)) if !facts.is_over => facts,
            _ => return Ok(Vec::new()),
        };
        let mut held = now.channels().to_vec();
        let mut opened = Opened::default();
        for connection in &reads.connections {
            let mut rules = Vec::new();
            for rule in lacking(&held) {
                if rule.workspace_type != connection.workspace_type {
                    continue;
                }
                let name = channel_name(connection.workspace_type, rule.prefix(), &parts, 1);
                let was_refused =
                    log::was_channel_refused(&self.pool, record, connection.workspace_type, &name);
                if !was_refused.await.unwrap_or(false) {
                    rules.push(rule);
                }
            }
            if rules.is_empty() {
                continue;
            }
            let opening = Opening {
                parts: &parts,
                is_private: now.is_private,
                is_later: true,
            };
            let in_workspace = self
                .open_in(reads, connection, &rules, opening, &held)
                .await;
            held.extend(in_workspace.channels.iter().cloned());
            opened.channels.extend(in_workspace.channels);
            opened
                .members_not_added
                .extend(in_workspace.members_not_added);
        }
        drop(lock);
        self.note_not_added(&reads.connections, record, &opened.members_not_added)
            .await;
        Ok(opened.channels)
    }

    /// The first message of a channel opened for a record later: what it is for, and why it was
    /// opened, with the record's buttons (`postLaterChannelIntro`).
    async fn introduce_later(
        &self,
        reads: &Reads,
        channels: &[WorkspaceRecordChannel],
        rules: &[&ChannelRule],
    ) {
        let record = &reads.record;
        let link = dashboard_link(&self.public_base_url, record);
        let name = reads.facts.display_name();
        let has_title = reads.facts.number.is_some() && !reads.facts.title.trim().is_empty();
        let heading = if has_title {
            FeedMarkdown::template(
                &["📌 This channel is for **[", "](", ")**: ", ""],
                &[
                    MarkdownArg::Text(&name),
                    MarkdownArg::Text(&link),
                    MarkdownArg::Text(&reads.facts.title),
                ],
            )
        } else {
            FeedMarkdown::template(
                &["📌 This channel is for **[", "](", ")**."],
                &[MarkdownArg::Text(&name), MarkdownArg::Text(&link)],
            )
        };
        let word = record_word(record);
        let rule = rules
            .first()
            .map(|rule| rule.name.trim())
            .unwrap_or_default();
        let why = if rule.is_empty() {
            FeedMarkdown::template(
                &[
                    "OneUptime created it when the ",
                    " matched a notification rule, and posts the ",
                    "'s updates here.",
                ],
                &[MarkdownArg::Text(word), MarkdownArg::Text(word)],
            )
        } else {
            FeedMarkdown::template(
                &[
                    "OneUptime created it when the ",
                    " matched the rule **",
                    "**, and posts the ",
                    "'s updates here.",
                ],
                &[
                    MarkdownArg::Text(word),
                    MarkdownArg::Text(rule),
                    MarkdownArg::Text(word),
                ],
            )
        };
        let markdown = format!("{}\n\n{}", heading.as_str(), why.as_str());
        self.post_in_new_channels(reads, channels, &markdown).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace_connection::ProjectAuth;
    use ou_db_pg::workspace_messaging::WorkspaceEventType;
    use serde_json::{json, Value};

    fn connection(workspace_type: WorkspaceType, misc_data: Value) -> Connection {
        Connection {
            workspace_type,
            auth: ProjectAuth {
                id: None,
                is_broken: false,
                workspace_project_id: "T0".to_string(),
                auth_token: "xoxb".to_string(),
                auth_token_expires_at: None,
                misc_data,
            },
        }
    }

    fn rule(id: &str, workspace_type: WorkspaceType, json: Value) -> ChannelRule {
        ChannelRule {
            id: id.to_string(),
            name: id.to_string(),
            workspace_type,
            event_type: WorkspaceEventType::Incident,
            json,
            is_broken: false,
        }
    }

    fn inc_42() -> ChannelNameParts {
        ChannelNameParts::of(
            WorkspaceEventType::Incident,
            &WorkspaceChannelNameSource::Numbered {
                number: 42,
                number_with_prefix: Some("INC-42".to_string()),
            },
        )
    }

    #[test]
    fn rules_that_ask_for_one_name_in_one_team_share_the_channel() {
        let names = |connection: &Connection, rules: &[ChannelRule]| {
            let rules: Vec<&ChannelRule> = rules.iter().collect();
            asked_for(connection, &rules, &inc_42())
                .into_iter()
                .map(|asked| (asked.name, asked.team_id, asked.rule_ids.join("+")))
                .collect::<Vec<_>>()
        };
        let some = |team: &str| Some(team.to_string());
        let slack = [
            rule(
                "a",
                WorkspaceType::Slack,
                json!({ "newChannelTemplateName": "Prod-" }),
            ),
            rule(
                "b",
                WorkspaceType::Slack,
                json!({ "newChannelTemplateName": "prod-" }),
            ),
            rule(
                "c",
                WorkspaceType::Slack,
                json!({ "teamToCreateChannelIn": "T1" }),
            ),
            rule("d", WorkspaceType::Slack, json!({})),
        ];
        // A project connected to one Slack workspace has no other to open it in.
        assert_eq!(
            names(&connection(WorkspaceType::Slack, json!({})), &slack),
            [
                ("prod-inc-42".to_string(), None, "a+b".to_string()),
                ("inc-42".to_string(), None, "c+d".to_string()),
            ]
        );
        let teams = [
            rule(
                "a",
                WorkspaceType::MicrosoftTeams,
                json!({ "teamToCreateChannelIn": "T1" }),
            ),
            rule("b", WorkspaceType::MicrosoftTeams, json!({})),
            rule(
                "c",
                WorkspaceType::MicrosoftTeams,
                json!({ "teamToCreateChannelIn": "T2" }),
            ),
        ];
        assert_eq!(
            names(
                &connection(WorkspaceType::MicrosoftTeams, json!({ "teamId": "T1" })),
                &teams
            ),
            [
                ("inc-42".to_string(), some("T1"), "a+b".to_string()),
                ("inc-42".to_string(), some("T2"), "c".to_string()),
            ]
        );
    }

    #[test]
    fn a_rule_has_its_channel_once_one_was_opened_for_it_or_by_its_name() {
        let slack = connection(WorkspaceType::Slack, json!({}));
        let asks = rule("a", WorkspaceType::Slack, json!({}));
        let mut channel = WorkspaceRecordChannel::new(WorkspaceType::Slack, "C1", "renamed");
        channel.notification_rule_ids = vec!["A".to_string()];
        let has = |channel: &WorkspaceRecordChannel| {
            has_channel_of(&slack, &asks, std::slice::from_ref(channel), &inc_42())
        };
        assert!(has(&channel), "opened for the rule");
        channel.notification_rule_ids = vec!["other".to_string()];
        assert!(!has(&channel));
        channel.name = "inc-42".to_string();
        assert!(has(&channel), "by the name it asks for");
        channel.workspace_type = WorkspaceType::Mattermost;
        assert!(!has(&channel), "in another workspace");
    }

    #[test]
    fn record_word_names_every_workspace_event_type() {
        for (kind, expected) in [
            (WorkspaceEventType::Incident, "incident"),
            (WorkspaceEventType::Alert, "alert"),
            (WorkspaceEventType::IncidentEpisode, "incident episode"),
            (WorkspaceEventType::AlertEpisode, "alert episode"),
            (
                WorkspaceEventType::ScheduledMaintenance,
                "maintenance event",
            ),
            (WorkspaceEventType::Monitor, "monitor"),
            (WorkspaceEventType::OnCallDutyPolicy, "on-call policy"),
            (WorkspaceEventType::SecurityCase, "security case"),
            (WorkspaceEventType::SecurityHunt, "hunt"),
            (WorkspaceEventType::ServiceLevelObjective, "SLO"),
        ] {
            let rec = WorkspaceRecord::new("p", kind, "r");
            assert_eq!(record_word(&rec), expected);
        }
    }
}
