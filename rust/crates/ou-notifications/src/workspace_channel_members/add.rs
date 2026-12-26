//! Adding people to record workspace channels (`ChannelMembers::add`).

use super::*;
use ou_db_pg::project_people::known_among;

impl ChannelMembers {
    /// Adds people to one of the record's own Slack, Mattermost or Matrix channels (`add`): each user
    /// named, and everybody in each team named, once - members of the project only. Each is
    /// answered on their own (added, in it already, not found in the workspace...); the channel's
    /// state is answered instead when it can take nobody. Whoever was added is written to the
    /// record's feed, in one entry by the person who added them, and to its Notification Logs.
    pub async fn add(
        &self,
        record: &ChannelRecord,
        channels: &[StoredChannel],
        channel_id: &str,
        actor: Uuid,
        user_ids: &[Uuid],
        team_ids: &[Uuid],
    ) -> Result<AddAnswer, AddError> {
        let noun = record.noun();
        let Some(channel) = channels.iter().find(|channel| channel.id == channel_id) else {
            return Err(AddError::NotFound(format!(
                "This channel is not one of this {noun}'s channels."
            )));
        };
        if channel.workspace_type == WorkspaceType::MicrosoftTeams {
            return Err(AddError::Refused(
                "People are added to a Microsoft Teams channel in Microsoft Teams: its team, or for a private channel its owners, decide who can open it.".to_string(),
            ));
        }
        let people = self
            .people_to_add(record.project_id, user_ids, team_ids)
            .await?;
        if people.is_empty() {
            // A team picked with nobody in it - none of its members has joined the project yet -
            // is said so, not taken for an empty request.
            return Err(AddError::Refused(
                match (user_ids.len(), team_ids.len()) {
                    (0, 1) => "The team you picked has nobody in it yet.",
                    (0, teams) if teams > 1 => "The teams you picked have nobody in them yet.",
                    _ => "Choose at least one person or team to add.",
                }
                .to_string(),
            ));
        }
        if people.len() > ADD_MAX_PEOPLE {
            return Err(AddError::Refused(format!(
                "Add at most {ADD_MAX_PEOPLE} people at a time."
            )));
        }
        let addition = match channel.workspace_type {
            WorkspaceType::Mattermost => {
                self.add_to_mattermost_channel(record.project_id, channel, &people)
                    .await?
            }
            WorkspaceType::Matrix => {
                self.add_to_matrix_channel(record.project_id, channel, &people)
                    .await?
            }
            _ => {
                self.add_to_slack_channel(record.project_id, channel, &people)
                    .await?
            }
        };
        let added: Vec<Uuid> = addition
            .answer
            .results
            .iter()
            .filter(|result| result.outcome == AddOutcome::Added)
            .map(|result| result.user_id)
            .collect();
        if !added.is_empty() {
            self.record_additions(
                record,
                channel,
                addition.channel_url.as_deref(),
                actor,
                &added,
            )
            .await;
        }
        Ok(addition.answer)
    }

    /// The users and the members of the teams named, once each, in order (`getPeople`).
    async fn people_to_add(
        &self,
        project_id: Uuid,
        user_ids: &[Uuid],
        team_ids: &[Uuid],
    ) -> Result<Vec<Uuid>, AddError> {
        let mut people: Vec<Uuid> = Vec::new();
        for user in user_ids {
            if !people.contains(user) {
                people.push(*user);
            }
        }
        if !team_ids.is_empty() {
            let teams = people::people_of_teams(&self.pool, project_id, team_ids)
                .await
                .map_err(|error| unavailable(&error))?;
            for user in teams {
                if !people.contains(&user) {
                    people.push(user);
                }
            }
        }
        Ok(people)
    }

    /// The people being added, as OneUptime knows them (`addEachPerson`'s reads): somebody the
    /// project does not know has no name here.
    async fn roster(&self, project_id: Uuid, people: &[Uuid]) -> Result<Roster, AddError> {
        let read = async {
            let known = known_among(&self.pool, project_id, people).await?;
            let known: Vec<Uuid> = known.into_iter().collect();
            Ok::<_, sqlx::Error>(Roster {
                people: people::people(&self.pool, &known).await?,
                members: people::members(&self.pool, project_id, people)
                    .await?
                    .into_iter()
                    .collect(),
                withheld: people::withheld(&self.pool, project_id, people).await?,
            })
        };
        read.await.map_err(|error| unavailable(&error))
    }

    /// Each person in turn, members of the project only, answered on their own - until the channel
    /// itself refuses, when nobody else would be added either (`addEachPerson`).
    fn answer_with(answer: &mut AddAnswer, roster: &Roster, user: Uuid, attempt: Attempt) -> bool {
        match attempt {
            Attempt::Channel(state) => {
                answer.channel_state = Some(state);
                false
            }
            Attempt::Outcome(outcome) => {
                answer.results.push(AddResult {
                    user_id: user,
                    name: roster.name(user),
                    outcome,
                });
                true
            }
        }
    }

    /// Invites one person into a Slack channel (`invite`), and answers how it went for them - or,
    /// when the channel itself refused, the channel's state. A public channel the app is not in is
    /// joined first, once, as the app joins one before it posts there.
    async fn invite_to_slack(
        &self,
        token: &str,
        channel_id: &str,
        channel: &SlackChannel,
        account: &str,
        may_join: bool,
    ) -> Invite {
        let invited = self.slack_invite(token, channel_id, account).await;
        match invite_step(invited, channel, may_join) {
            InviteStep::Outcome(outcome) => Invite::Outcome {
                outcome,
                joined: false,
            },
            InviteStep::Channel(state) => Invite::Channel(state),
            InviteStep::Join => {
                if let Err(refusal) = self.slack_join(token, channel_id).await {
                    return Invite::Channel(refusal.channel_state());
                }
                let again = self.slack_invite(token, channel_id, account).await;
                match invite_step(again, channel, false) {
                    InviteStep::Outcome(outcome) => Invite::Outcome {
                        outcome,
                        joined: true,
                    },
                    InviteStep::Channel(state) => Invite::Channel(state),
                    InviteStep::Join => Invite::Channel(ChannelState::Unreachable),
                }
            }
        }
    }

    /// Adds people to a Slack channel the record holds, through the app (`addToSlackChannel`).
    async fn add_to_slack_channel(
        &self,
        project_id: Uuid,
        channel: &StoredChannel,
        people: &[Uuid],
    ) -> Result<Addition, AddError> {
        let Some(connection) = self
            .slack_connection(project_id)
            .await
            .map_err(AddError::Unavailable)?
        else {
            return Ok(Addition::of_channel(ChannelState::NotConnected));
        };
        let token = connection.token.as_str();
        let facts = match self.slack_channel(token, &channel.id).await {
            Ok(facts) if facts.is_archived => {
                return Ok(Addition::of_channel(ChannelState::Archived))
            }
            Ok(facts) => facts,
            Err(refusal) => return Ok(Addition::of_channel(refusal.channel_state())),
        };
        let mut member_ids = match self.slack_member_ids(token, &channel.id, READ_LIMIT).await {
            Ok(ids) => ids,
            Err(refusal) => return Ok(Addition::of_channel(refusal.channel_state())),
        };
        let roster = self.roster(project_id, people).await?;
        let mut has_joined = false;
        let mut answer = AddAnswer::default();
        for &user in people {
            let attempt = if !roster.members.contains(&user) {
                Attempt::Outcome(AddOutcome::NotProjectMember)
            } else {
                match self
                    .slack_account(project_id, token, user, &roster.email(user), false)
                    .await
                {
                    Err(AccountError::Slack(refusal)) if refusal.is_not_connected() => {
                        Attempt::Channel(refusal.channel_state())
                    }
                    Err(_) => Attempt::Outcome(AddOutcome::TryAgain),
                    Ok(None) => Attempt::Outcome(AddOutcome::NotFound),
                    Ok(Some(account)) if member_ids.contains(&account) => {
                        Attempt::Outcome(AddOutcome::AlreadyIn)
                    }
                    Ok(Some(account)) => {
                        match self
                            .invite_to_slack(token, &channel.id, &facts, &account, !has_joined)
                            .await
                        {
                            Invite::Channel(state) => Attempt::Channel(state),
                            Invite::Outcome { outcome, joined } => {
                                has_joined = has_joined || joined;
                                if outcome == AddOutcome::Added {
                                    member_ids.push(account);
                                }
                                Attempt::Outcome(outcome)
                            }
                        }
                    }
                }
            };
            if !Self::answer_with(&mut answer, &roster, user, attempt) {
                break;
            }
        }
        Ok(Addition {
            answer,
            channel_url: slack_channel_url(&connection.team_id, &channel.id),
        })
    }

    /// Adds people to a Mattermost channel the record holds, through the bot
    /// (`addToMattermostChannel`). It reads the channel first, for what Mattermost would not
    /// refuse: an archived channel, and somebody in it already.
    async fn add_to_mattermost_channel(
        &self,
        project_id: Uuid,
        channel: &StoredChannel,
        people: &[Uuid],
    ) -> Result<Addition, AddError> {
        let Some(connection) = self
            .mattermost_connection(project_id)
            .await
            .map_err(AddError::Unavailable)?
        else {
            return Ok(Addition::of_channel(ChannelState::NotConnected));
        };
        if !is_mattermost_id(&channel.id) {
            return Ok(Addition::of_channel(ChannelState::Unreachable));
        }
        let facts = match self.mattermost_channel(&connection, &channel.id).await {
            Ok(facts) if facts.is_archived => {
                return Ok(Addition::of_channel(ChannelState::Archived))
            }
            Ok(facts) => facts,
            Err(error) => return Ok(Addition::of_channel(mattermost::channel_state(&error))),
        };
        let mut member_ids: HashSet<String> = match self
            .mattermost_members_to_add_to(&connection, &channel.id, &facts, READ_LIMIT)
            .await
        {
            Ok(members) => members.into_iter().map(|member| member.id).collect(),
            Err(error) => return Ok(Addition::of_channel(mattermost::channel_state(&error))),
        };
        let roster = self.roster(project_id, people).await?;
        let mut answer = AddAnswer::default();
        for &user in people {
            let attempt = if !roster.members.contains(&user) {
                Attempt::Outcome(AddOutcome::NotProjectMember)
            } else {
                match self
                    .mattermost_account(project_id, &connection, user, &roster.email(user))
                    .await
                {
                    Err(AccountError::Server(error)) if mattermost::is_unauthorized(&error) => {
                        Attempt::Channel(ChannelState::NotConnected)
                    }
                    Err(_) => Attempt::Outcome(AddOutcome::TryAgain),
                    Ok(None) => Attempt::Outcome(AddOutcome::NotFound),
                    Ok(Some(account)) if member_ids.contains(&account) => {
                        Attempt::Outcome(AddOutcome::AlreadyIn)
                    }
                    Ok(Some(account)) => {
                        match self
                            .mattermost_invite(&connection, &channel.id, &account)
                            .await
                        {
                            mattermost::Invited::Added => {
                                member_ids.insert(account);
                                Attempt::Outcome(AddOutcome::Added)
                            }
                            mattermost::Invited::NotInTeam => {
                                Attempt::Outcome(AddOutcome::NotInTeam)
                            }
                            mattermost::Invited::NotFound => Attempt::Outcome(AddOutcome::NotFound),
                            mattermost::Invited::TryAgain => Attempt::Outcome(AddOutcome::TryAgain),
                            mattermost::Invited::Refused => Attempt::Outcome(AddOutcome::Refused),
                            mattermost::Invited::Channel(state) => Attempt::Channel(state),
                        }
                    }
                }
            };
            if !Self::answer_with(&mut answer, &roster, user, attempt) {
                break;
            }
        }
        let team_id = facts.team_id.as_deref().or(channel.team_id.as_deref());
        Ok(Addition {
            answer,
            channel_url: Self::mattermost_url(&connection, &facts.name, team_id),
        })
    }

    /// Adds people to a Matrix room the record holds, through the bot (`addToMatrixChannel`).
    async fn add_to_matrix_channel(
        &self,
        project_id: Uuid,
        channel: &StoredChannel,
        people: &[Uuid],
    ) -> Result<Addition, AddError> {
        let Some(connection) = self
            .matrix_connection(project_id)
            .await
            .map_err(AddError::Unavailable)?
        else {
            return Ok(Addition::of_channel(ChannelState::NotConnected));
        };
        if !matrix::is_room_id(&channel.id) {
            return Ok(Addition::of_channel(ChannelState::Unreachable));
        }
        let mut member_ids: HashSet<String> =
            match self.matrix_members(&connection, &channel.id).await {
                Ok(members) => members.into_iter().map(|member| member.user_id).collect(),
                Err(error) => return Ok(Addition::of_channel(matrix::channel_state(&error))),
            };
        let roster = self.roster(project_id, people).await?;
        let mut answer = AddAnswer::default();
        for &user in people {
            let attempt = if !roster.members.contains(&user) {
                Attempt::Outcome(AddOutcome::NotProjectMember)
            } else {
                match self
                    .matrix_account(project_id, user)
                    .await
                    .map_err(|error| unavailable(&error))?
                {
                    None => Attempt::Outcome(AddOutcome::NotFound),
                    Some(account) if member_ids.contains(&account) => {
                        Attempt::Outcome(AddOutcome::AlreadyIn)
                    }
                    Some(account) => {
                        match self.matrix_invite(&connection, &channel.id, &account).await {
                            matrix::Invited::Added => {
                                member_ids.insert(account);
                                Attempt::Outcome(AddOutcome::Added)
                            }
                            matrix::Invited::TryAgain => Attempt::Outcome(AddOutcome::TryAgain),
                            matrix::Invited::Refused => Attempt::Outcome(AddOutcome::Refused),
                            matrix::Invited::Channel(state) => Attempt::Channel(state),
                        }
                    }
                }
            };
            if !Self::answer_with(&mut answer, &roster, user, attempt) {
                break;
            }
        }
        Ok(Addition {
            answer,
            channel_url: matrix_channel_url(
                &channel.id,
                None,
                connection.web_client_url.as_deref(),
            ),
        })
    }

    /// The record's Notification Logs rows and its feed entry for the people added
    /// (`recordAdditions`). Neither may undo the additions: a failure is logged.
    async fn record_additions(
        &self,
        record: &ChannelRecord,
        channel: &StoredChannel,
        channel_url: Option<&str>,
        actor: Uuid,
        added: &[Uuid],
    ) {
        let project_id = record.project_id.to_string();
        let logged = WorkspaceRecord::new(project_id.clone(), record.kind, record.id.to_string());
        let message = format!("User was invited to channel \"{}\"", channel.name);
        for user in added {
            let user_id = user.to_string();
            let mut entry = Entry::new(
                &logged,
                channel.workspace_type,
                Action::InviteUser,
                &channel.id,
                &channel.name,
            );
            entry.user_id = Some(&user_id);
            entry.message = Some(&message);
            log::write(&self.pool, entry).await;
        }
        let service = self.posts.service();
        let mut others: Vec<MarkdownText> = Vec::new();
        for user in added.iter().filter(|user| **user != actor) {
            match user_markdown(
                service,
                &self.dashboard,
                &user.to_string(),
                Some(&project_id),
            )
            .await
            {
                Ok(markdown) => others.push(markdown),
                Err(error) => {
                    tracing::error!(error = %error, "Could not write people added to a channel to the feed.");
                    return;
                }
            }
        }
        let markdown = feed_markdown(
            channel.workspace_type,
            &channel.name,
            channel_url,
            added.contains(&actor),
            &others,
        );
        create_feed_item(
            service,
            record.feed(),
            FeedItem {
                record_id: record.id.to_string(),
                project_id,
                event_type: "ChannelMemberAdded".to_string(),
                feed_info_in_markdown: markdown.into_string(),
                user_id: Some(actor.to_string()),
                ..FeedItem::default()
            },
        )
        .await;
    }
}

/// Whether the viewer is in a channel of `accounts`: none when OneUptime cannot tell who they are.
pub(super) fn viewer_status(viewer_account: Option<&str>, accounts: &[String]) -> ViewerStatus {
    match viewer_account {
        None => ViewerStatus::NotFound,
        Some(account) if accounts.iter().any(|id| id == account) => ViewerStatus::In,
        Some(_) => ViewerStatus::NotIn,
    }
}
