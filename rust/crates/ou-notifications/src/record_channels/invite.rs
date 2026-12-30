//! Inviting people to a record's channels, and naming in each channel whom OneUptime could not
//! add (Node's `WorkspaceNotificationRuleService.inviteUsersToChannelsBasedOnRules`,
//! `inviteUsersBasedOnRulesAndWorkspaceChannels` and `ChannelMembersNotAddedNotice`).
//!
//! A channel has one note, with everybody it could not be given so far: somebody who joins the
//! record later is added to it.

use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, WorkspaceInviteReason, WorkspaceRecord, WorkspaceRecordChannel,
    WorkspaceType,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{user_text, FEED_NOBODY_NAMED};
use ou_runtime::again::until_it_works;
use serde_json::{json, Value};
use uuid::Uuid;

use super::live::{self, MEMBERS_NOT_ADDED_KEY};
use super::log::{self, Action, Entry};
use super::owed::Owed;
use super::people::{connected_accounts, emails, members_among, users_in_teams, Invitees};
use super::reads::{Connection, Unread, PEOPLE};
use super::rule::is_channel_of_rule;
use super::RecordChannels;
use crate::workspace_bot_posts::{BotPost, PostBlock};
use crate::workspace_refusal::workspace_display_name;

/// "**Ana**", "**Ana** and **Bob**", "**Ana**, **Bob** and **Cy**".
fn list_names(names: &[String]) -> MarkdownText {
    let bold: Vec<MarkdownText> = names
        .iter()
        .map(|name| FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(name)]))
        .collect();
    let args: Vec<MarkdownArg<'_>> = bold.iter().map(MarkdownArg::Markdown).collect();
    match args.split_last() {
        Some((last, first)) if !first.is_empty() => FeedMarkdown::template(
            &["", " and ", ""],
            &[
                MarkdownArg::Markdown(&FeedMarkdown::join(first, ", ")),
                *last,
            ],
        ),
        _ => FeedMarkdown::join(&args, ""),
    }
}

/// The note naming who could not be added to a channel (`getNote`).
fn note(workspace: WorkspaceType, names: &[String], connect_link: &str) -> String {
    let shown = workspace_display_name(workspace);
    let missing = if names.len() == 1 {
        FeedMarkdown::template(
            &[
                "👥 ",
                " could not be added to this channel: they have not connected their ",
                " account to OneUptime yet, and it could not be found by their email address.",
            ],
            &[
                MarkdownArg::Markdown(&list_names(names)),
                MarkdownArg::Text(shown),
            ],
        )
    } else {
        FeedMarkdown::template(
            &[
                "👥 ",
                " could not be added to this channel: they have not connected their ",
                " accounts to OneUptime yet, and they could not be found by their email addresses.",
            ],
            &[
                MarkdownArg::Markdown(&list_names(names)),
                MarkdownArg::Text(shown),
            ],
        )
    };
    // Slack connects an account with one sign-in; Mattermost sends the account a link first.
    let how = if workspace == WorkspaceType::Mattermost {
        "to connect their account"
    } else {
        "to connect in one click"
    };
    let what_to_do = FeedMarkdown::template(
        &[
            "Add them here yourself, or send them this link ",
            ": [Connect ",
            " account](",
            ").",
        ],
        &[
            MarkdownArg::Text(how),
            MarkdownArg::Text(shown),
            MarkdownArg::Text(connect_link),
        ],
    );
    format!("{} {}", missing.as_str(), what_to_do.as_str())
}

/// The page of a workspace in User Settings, where its account is connected.
fn settings_page(workspace: WorkspaceType) -> &'static str {
    match workspace {
        WorkspaceType::Slack => "slack-integration",
        WorkspaceType::MicrosoftTeams => "microsoft-teams-integration",
        WorkspaceType::Mattermost => "mattermost-integration",
        WorkspaceType::Matrix => "matrix-integration",
    }
}

impl RecordChannels {
    /// Who people are in a workspace (`findWorkspaceUserIdsToInvite`): by the account they
    /// connected, or else, in Slack and Mattermost, by their email address. Two people never share
    /// an account: the second of them is not found.
    async fn find_invitees(
        &self,
        project_id: Uuid,
        connection: &Connection,
        people: &[Uuid],
    ) -> Result<Invitees, sqlx::Error> {
        let workspace = connection.workspace_type;
        let accounts = connected_accounts(&self.pool, project_id, workspace, people).await?;
        let mut invitees = Invitees::default();
        let mut not_connected = Vec::new();
        for person in people {
            match accounts.get(person) {
                Some(account) => invitees.found.push((*person, account.clone())),
                None => not_connected.push(*person),
            }
        }
        if !matches!(workspace, WorkspaceType::Slack | WorkspaceType::Mattermost) {
            invitees.not_found = not_connected;
            return Ok(invitees);
        }
        let emails = emails(&self.pool, &not_connected).await?;
        for person in not_connected {
            let email = emails.get(&person).map(String::as_str).unwrap_or_default();
            let account = self
                .posts
                .account_by_email(workspace, &connection.auth, email)
                .await
                .unwrap_or_else(|reason| {
                    tracing::debug!(
                        workspace = workspace.as_str(),
                        %reason,
                        "somebody could not be looked up by their email address to invite them to a channel"
                    );
                    None
                });
            match account {
                Some(account) if !invitees.found.iter().any(|(_, known)| *known == account) => {
                    invitees.found.push((person, account));
                }
                _ => invitees.not_found.push(person),
            }
        }
        Ok(invitees)
    }

    /// Adds people to channels, and writes in Notification Logs who was and who was refused: the
    /// people who could not be found in the workspace. Microsoft Teams adds nobody to a channel.
    pub(crate) async fn invite(
        &self,
        record: &WorkspaceRecord,
        connection: &Connection,
        channels: &[WorkspaceRecordChannel],
        people: &[Uuid],
    ) -> Vec<Uuid> {
        let workspace = connection.workspace_type;
        let Ok(project_id) = Uuid::try_parse(&record.project_id) else {
            return Vec::new();
        };
        if workspace == WorkspaceType::MicrosoftTeams || channels.is_empty() || people.is_empty() {
            return Vec::new();
        }
        let found = until_it_works(
            "reading the people to invite to a record's channels",
            || self.find_invitees(project_id, connection, people),
        );
        let invitees = match found.await {
            Ok(invitees) => invitees,
            Err(error) => {
                tracing::error!(
                    record_id = %record.id,
                    error = %error,
                    "the people to invite to a record's channels could not be read"
                );
                return Vec::new();
            }
        };
        for (person, account) in &invitees.found {
            let person = person.to_string();
            for channel in channels {
                let invited = self
                    .posts
                    .invite(workspace, &connection.auth, &channel.id, account)
                    .await;
                let mut entry = Entry::new(
                    record,
                    workspace,
                    Action::InviteUser,
                    &channel.id,
                    &channel.name,
                );
                entry.user_id = Some(&person);
                if let Err(reason) = &invited {
                    entry.error = Some(reason);
                }
                log::write(&self.pool, entry).await;
            }
        }
        invitees.not_found
    }

    /// Invites people who just joined a record to its channels: those of the rules that add people
    /// for `reason`. A job does it when it cannot be done yet.
    pub(crate) async fn invite_joined(
        &self,
        record: &WorkspaceRecord,
        people: &[Uuid],
        reason: WorkspaceInviteReason,
    ) {
        if people.is_empty() {
            return;
        }
        self.do_or_owe(Owed::Invite {
            record: record.clone(),
            people: people.to_vec(),
            reason,
        })
        .await;
    }

    pub(super) async fn invite_joined_now(
        &self,
        record: &WorkspaceRecord,
        people: &[Uuid],
        reason: WorkspaceInviteReason,
    ) -> Result<(), Unread> {
        let Ok(project_id) = Uuid::try_parse(&record.project_id) else {
            return Ok(());
        };
        let reads = self.read(record).await?;
        let Some(reads) = reads.filter(|reads| !reads.facts.channels().is_empty()) else {
            return Ok(());
        };
        let people = members_among(&self.pool, project_id, people)
            .await
            .map_err(Unread::of(PEOPLE))?;
        if people.is_empty() {
            return Ok(());
        }
        for connection in &reads.connections {
            let channels: Vec<WorkspaceRecordChannel> = reads
                .facts
                .channels()
                .iter()
                .filter(|channel| channel.workspace_type == connection.workspace_type)
                .filter(|channel| {
                    reads
                        .rules
                        .iter()
                        .any(|rule| rule.invites(reason) && is_channel_of_rule(channel, &rule.id))
                })
                .cloned()
                .collect();
            let not_found = self.invite(record, connection, &channels, &people).await;
            if !not_found.is_empty() {
                let members = ChannelMembersNotAdded::new(
                    connection.workspace_type,
                    channels,
                    not_found.iter().map(Uuid::to_string).collect(),
                );
                self.note_not_added(&reads.connections, record, &[members])
                    .await;
            }
        }
        Ok(())
    }

    /// Invites the members of teams that now own a record, by a job when it cannot be done yet.
    pub(crate) async fn invite_teams(&self, record: &WorkspaceRecord, team_ids: &[Uuid]) {
        if team_ids.is_empty() {
            return;
        }
        self.do_or_owe(Owed::InviteTeams {
            record: record.clone(),
            team_ids: team_ids.to_vec(),
        })
        .await;
    }

    pub(super) async fn invite_teams_now(
        &self,
        record: &WorkspaceRecord,
        team_ids: &[Uuid],
    ) -> Result<(), Unread> {
        let people = users_in_teams(&self.pool, team_ids)
            .await
            .map_err(Unread::of(PEOPLE))?;
        if people.is_empty() {
            return Ok(());
        }
        self.invite_joined_now(record, &people, WorkspaceInviteReason::Owners)
            .await
    }

    /// Says in channels who could not be added to them, and in a new Microsoft Teams channel who
    /// is on call.
    pub(crate) async fn note_not_added(
        &self,
        connections: &[Connection],
        record: &WorkspaceRecord,
        members: &[ChannelMembersNotAdded],
    ) {
        for members in members {
            let Some(connection) = connections
                .iter()
                .find(|connection| connection.workspace_type == members.workspace_type)
            else {
                continue;
            };
            for channel in &members.channels {
                if !members.on_call.is_empty() {
                    self.mention_who_is_on_call(record, connection, channel, &members.on_call)
                        .await;
                }
                if let Err(error) = self
                    .note_in_channel(record, connection, channel, &members.user_ids)
                    .await
                {
                    tracing::error!(
                        record_id = %record.id,
                        channel = %channel.name,
                        error = %error,
                        "a channel could not be told who OneUptime could not add to it"
                    );
                }
            }
        }
    }

    /// Adds people to a channel's note, or posts it.
    async fn note_in_channel(
        &self,
        record: &WorkspaceRecord,
        connection: &Connection,
        channel: &WorkspaceRecordChannel,
        people: &[String],
    ) -> Result<(), sqlx::Error> {
        let workspace = connection.workspace_type;
        let Ok(project_id) = Uuid::try_parse(&record.project_id) else {
            return Ok(());
        };
        if people.is_empty()
            || !matches!(workspace, WorkspaceType::Slack | WorkspaceType::Mattermost)
        {
            return Ok(());
        }
        let key = format!("{project_id}:{MEMBERS_NOT_ADDED_KEY}:{}", channel.id);
        let Some(_lock) = self.lock_for_project(&record.project_id, &key).await else {
            tracing::warn!(
                record_id = %record.id,
                project_id = %record.project_id,
                channel_id = %channel.id,
                "timed out waiting for channel lock to post members-not-added note"
            );
            return Ok(());
        };
        let kept = live::find(
            &self.pool,
            project_id,
            MEMBERS_NOT_ADDED_KEY,
            Some(&channel.id),
        )
        .await?
        .into_iter()
        .next();
        let mut named: Vec<String> = kept
            .as_ref()
            .and_then(|kept| kept.data.get("userIds"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        let named_before = named.len();
        for person in people {
            if !named.contains(person) {
                named.push(person.clone());
            }
        }
        if kept.is_some() && named.len() == named_before {
            return Ok(());
        }
        let mut names = Vec::new();
        for person in &named {
            let name = user_text(&self.service, person, Some(&record.project_id))
                .await
                .unwrap_or_else(|_| FEED_NOBODY_NAMED.to_string());
            if !name.trim().is_empty() {
                names.push(name);
            }
        }
        if names.is_empty() {
            names.push("Someone".to_string());
        }
        let connect_link = format!(
            "{}/dashboard/{project_id}/user-settings/{}?connectAccount=true",
            self.public_base_url.trim_end_matches('/'),
            settings_page(workspace)
        );
        let blocks = [PostBlock::Markdown(note(workspace, &names, &connect_link))];
        let data = json!({ "userIds": named });
        if let Some(kept) = &kept {
            return self
                .update_kept(project_id, connection, kept, &blocks, None, &data)
                .await;
        }
        let text = match names.split_last() {
            Some((last, first)) if !first.is_empty() => {
                format!(
                    "{} and {last} could not be added to this channel",
                    first.join(", ")
                )
            }
            _ => format!("{} could not be added to this channel", names.concat()),
        };
        let channel_ids = [channel.id.clone()];
        let post = BotPost {
            channel_ids: &channel_ids,
            team_id: channel.team_id.as_deref(),
            text: Some(&text),
            ..BotPost::new(workspace, &blocks)
        };
        let sent = self
            .posts
            .post_as(project_id, &connection.auth, &post)
            .await;
        for message in &sent.threads {
            live::insert(
                &self.pool,
                live::NewKept {
                    project_id,
                    key: MEMBERS_NOT_ADDED_KEY,
                    workspace_type: workspace,
                    is_chat: false,
                    channel_id: &message.channel_id,
                    channel_name: &message.channel_name,
                    team_id: channel.team_id.as_deref(),
                    message_id: &message.thread_id,
                    content_hash: &live::content_hash(&blocks),
                    data: &data,
                },
            )
            .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_names_who_is_missing_and_how_to_add_them() {
        let names = |names: &[&str]| names.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(
            note(WorkspaceType::Slack, &names(&["Ana *Lee*"]), "https://ou.test/c"),
            "👥 **Ana \\*Lee\\*** could not be added to this channel: they have not connected their Slack account to OneUptime yet, and it could not be found by their email address. Add them here yourself, or send them this link to connect in one click: [Connect Slack account](https://ou.test/c)."
        );
        assert_eq!(
            note(
                WorkspaceType::Mattermost,
                &names(&["Ana", "Bob", "Cy"]),
                "https://ou.test/c"
            ),
            "👥 **Ana**, **Bob** and **Cy** could not be added to this channel: they have not connected their Mattermost accounts to OneUptime yet, and they could not be found by their email addresses. Add them here yourself, or send them this link to connect their account: [Connect Mattermost account](https://ou.test/c)."
        );
    }
}
