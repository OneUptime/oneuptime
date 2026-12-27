use super::*;
use crate::tries::WayOut;

impl WorkspaceBotPosts {
    // ------------------------------------------------------ Microsoft Teams

    pub(super) async fn post_in_teams(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        post: &BotPost<'_>,
        posts: &mut WorkspaceChannelPosts<'_>,
    ) -> Result<BotPostResponse, NotPosted> {
        let mut response = BotPostResponse::default();
        let mut channels: Vec<Channel> = Vec::new();
        let team_id = post.team_id.map(str::trim).filter(|id| !id.is_empty());
        for channel_name in post.channel_names {
            let Some(team_id) = team_id else {
                return Err("Team ID is required to resolve channel names."
                    .to_string()
                    .into());
            };
            match self
                .find_teams_channel(project_id, auth, team_id, channel_name)
                .await?
            {
                Some(channel) => channels.push(channel),
                // The rule's channel takes none of its posts (#12939).
                None => {
                    posts.record_channel_not_found(None);
                    response.refused(
                        "",
                        channel_name,
                        channel_not_found_reason(WorkspaceType::MicrosoftTeams, channel_name),
                        Some(PostRefusal::of_channel("ChannelNotFound")),
                    );
                }
            }
        }
        for channel_id in post.channel_ids {
            let Some(team_id) = team_id else {
                return Err("Team ID is required to resolve channel IDs."
                    .to_string()
                    .into());
            };
            channels.push(
                self.teams_channel_by_id(project_id, auth, team_id, channel_id)
                    .await,
            );
        }
        channels.retain(|channel| post.goes_to(channel));
        let chunks: Vec<&[PostBlock]> = if post.blocks.is_empty() {
            vec![&[]]
        } else {
            post.blocks.chunks(TEAMS_MAX_BLOCKS_PER_CARD).collect()
        };
        let cards: Vec<TeamsCard> = chunks
            .into_iter()
            .map(|blocks| TeamsCard {
                shown: teams_card(blocks, post.mentions, true),
                without_images: teams_card(blocks, post.mentions, false),
            })
            .collect();
        for channel in channels {
            let mut attempt = posts.start_post();
            let posted = self
                .post_cards_in_teams_channel(
                    project_id,
                    auth,
                    team_id.unwrap_or_default(),
                    &channel,
                    &cards,
                    post,
                )
                .await;
            match posted {
                Ok((parts, is_thread_gone)) => {
                    attempt.end(DeliveryOutcome::Sent);
                    response.posted(&channel, &parts, is_thread_gone);
                }
                Err(not_posted) => {
                    attempt.end(DeliveryOutcome::Failed);
                    response.refused(
                        &channel.id,
                        &channel.name,
                        not_posted.reason,
                        not_posted.refusal,
                    );
                }
            }
        }
        for chat_id in post.chat_ids {
            if post.except_channel_ids.contains(chat_id) {
                continue;
            }
            let name = chat_of(&auth.misc_data, chat_id)
                .and_then(|chat| chat.get("name"))
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .unwrap_or(chat_id)
                .to_string();
            let mut attempt = posts.start_post();
            match self
                .post_cards_in_teams_chat(auth, chat_id, &cards, post.text)
                .await
            {
                Ok(parts) => {
                    attempt.end(DeliveryOutcome::Sent);
                    response.posted(&Channel::new(chat_id, &name), &parts, false);
                }
                Err(not_posted) => {
                    attempt.end(DeliveryOutcome::Failed);
                    response.refused(chat_id, &name, not_posted.reason, not_posted.refusal);
                }
            }
        }
        Ok(response)
    }

    /// The project's Microsoft Graph token, or why there is none, in words for its members.
    pub async fn graph_token(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
    ) -> Result<String, String> {
        let connection = auth.teams_connection(&project_id.to_string());
        let token = self
            .teams
            .graph_token(&self.teams_app, &self.service, &connection);
        token.await.map_err(|none| none.to_string())
    }

    pub(super) fn teams_tags(&self) -> MicrosoftTeamsTags {
        MicrosoftTeamsTags::new(
            self.http.clone(),
            self.teams.clone(),
            self.teams_app.clone(),
            Arc::clone(&self.service),
        )
    }

    /// One Microsoft Graph read: its answer, or its refusal.
    pub(crate) async fn graph_get(&self, url: &str, token: &str) -> Result<Value, TeamsError> {
        let response = self
            .teams
            .ask(WayOut::ChatRequest, "Microsoft Graph", || {
                self.http
                    .get(url)
                    .bearer_auth(token)
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
            })
            .await?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(body);
        }
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: body
                .pointer("/error/code")
                .and_then(Value::as_str)
                .map(str::to_string),
            message: text,
        })
    }

    pub(crate) fn graph_url(&self, path: &str) -> String {
        format!("{}/v1.0{path}", self.teams.graph_origin())
    }

    /// The next page a Graph answer names, when it is on this cloud's Graph.
    pub(super) fn next_graph_page(&self, answer: &Value) -> Option<String> {
        let next = answer
            .get("@odata.nextLink")
            .and_then(Value::as_str)
            .filter(|next| !next.is_empty())?;
        if next.starts_with(&format!("{}/", self.teams.graph_origin())) {
            return Some(next.to_string());
        }
        validate_graph_next_link(next, self.teams.cloud).ok()?;
        Some(next.to_string())
    }

    /// The teams of the project's tenant, as Microsoft Graph lists them now, kept on the
    /// project's connection for the next look (`MicrosoftTeamsUtil.refreshTeams`): each with
    /// its id and its name.
    pub async fn refresh_teams(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
    ) -> Result<Vec<(String, String)>, String> {
        let token = self.graph_token(project_id, auth).await?;
        let mut teams: Vec<(String, String)> = Vec::new();
        let mut next = Some(self.graph_url("/teams"));
        for _ in 0..MICROSOFT_TEAMS_MAX_PAGES {
            let Some(url) = next else {
                break;
            };
            let answer = self.graph_get(&url, &token).await.map_err(|err| {
                tracing::error!(error = %err, "Could not read the teams of a Microsoft Teams tenant.");
                "Failed to fetch teams from Microsoft Teams".to_string()
            })?;
            for team in answer
                .get("value")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(id) = team
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                else {
                    continue;
                };
                let name = team
                    .get("displayName")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .unwrap_or("Unnamed Team");
                if !teams.iter().any(|(known, _)| known == id) {
                    teams.push((id.to_string(), name.to_string()));
                }
            }
            next = self.next_graph_page(&answer);
        }
        let available: Map<String, Value> = teams
            .iter()
            .map(|(id, name)| (id.clone(), json!({ "id": id, "name": name })))
            .collect();
        // Only the teams are written, over whatever else the connection keeps by now.
        let kept = sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken"
               SET "miscData" = COALESCE("miscData", '{}'::jsonb) || jsonb_build_object('availableTeams', $2::jsonb)
               WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams' AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(Value::Object(available))
        .execute(&self.pool)
        .await;
        if let Err(err) = kept {
            tracing::error!(error = %err, "Could not keep the teams of a Microsoft Teams connection.");
        }
        Ok(teams)
    }

    /// The channels of a team, as Microsoft Graph lists them now.
    async fn channels_of_team(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        team_id: &str,
    ) -> Result<Vec<Channel>, NotPosted> {
        let token = self.graph_token(project_id, auth).await?;
        let url = self.graph_url(&format!("/teams/{}/channels", encode(team_id)));
        let answer = self.graph_get(&url, &token).await.map_err(|err| {
            NotPosted::refused(describe_teams_error(&err), of_microsoft_teams(&err, false))
        })?;
        let listed = answer.get("value").and_then(Value::as_array);
        let channels = listed
            .into_iter()
            .flatten()
            .map(|channel| teams_channel(channel, team_id));
        Ok(channels
            .filter(|channel| !channel.id.is_empty() && !channel.name.is_empty())
            .collect())
    }

    /// The id and the name of each channel of a team that the bot can post in: Microsoft Teams
    /// lets no bot post in a shared one (`getAllWorkspaceChannels`).
    pub async fn teams_channels(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        team_id: &str,
    ) -> Result<Vec<(String, String)>, String> {
        let channels = self.channels_of_team(project_id, auth, team_id).await;
        let channels = channels.map_err(|not_read| not_read.reason)?;
        Ok(channels
            .into_iter()
            .filter(|channel| channel.membership_type.as_deref() != Some("shared"))
            .map(|channel| (channel.id, channel.name))
            .collect())
    }

    /// A channel of a team by its name (`getWorkspaceChannelByName`).
    pub(super) async fn find_teams_channel(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        team_id: &str,
        channel_name: &str,
    ) -> Result<Option<Channel>, NotPosted> {
        let wanted = channel_name.to_lowercase();
        let channels = self.channels_of_team(project_id, auth, team_id).await?;
        Ok(channels
            .into_iter()
            .find(|channel| channel.name.to_lowercase() == wanted))
    }

    /// A channel of a team by its id (`getWorkspaceChannelFromChannelId`); one Graph does not
    /// name goes by its id.
    pub(super) async fn teams_channel_by_id(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        team_id: &str,
        channel_id: &str,
    ) -> Channel {
        let answer = match self.graph_token(project_id, auth).await {
            Ok(token) => self
                .graph_get(
                    &self.graph_url(&format!(
                        "/teams/{}/channels/{}",
                        encode(team_id),
                        encode(channel_id)
                    )),
                    &token,
                )
                .await
                .map_err(|err| err.to_string()),
            Err(err) => Err(err),
        };
        match answer {
            Ok(answer) if answer.get("displayName").and_then(Value::as_str).is_some() => {
                let mut channel = teams_channel(&answer, team_id);
                channel.id = channel_id.to_string();
                channel
            }
            Ok(_) => Channel::new(channel_id, channel_id),
            Err(err) => {
                tracing::debug!(error = %err, %channel_id, "Microsoft Graph did not name a channel.");
                Channel::new(channel_id, channel_id)
            }
        }
    }

    /// Whether this deployment's app is in a team, as Microsoft Graph tells it
    /// (`isAppInstalledInTeam`): the app whose `externalId` is this deployment's client id.
    /// Only a list read to its end says it is not.
    pub(super) async fn is_app_installed_in_team(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        team_id: &str,
    ) -> InstallState {
        let Some(client_id) = self.teams_app.client_id.as_deref().map(str::trim) else {
            return InstallState::Unknown;
        };
        let Ok(token) = self.graph_token(project_id, auth).await else {
            return InstallState::Unknown;
        };
        let mut next = Some(self.graph_url(&format!(
            "/teams/{}/installedApps?$expand=teamsApp",
            encode(team_id)
        )));
        for _ in 0..MICROSOFT_TEAMS_MAX_PAGES {
            let Some(url) = next else {
                return InstallState::NotInstalled;
            };
            let answer = match self.graph_get(&url, &token).await {
                Ok(answer) => answer,
                Err(err) => {
                    let is_denied = matches!(
                        &err,
                        TeamsError::Api { status_code, message, .. }
                            if *status_code == 403
                                || ["authorization_requestdenied", "accessdenied", "insufficient privileges"]
                                    .iter()
                                    .any(|words| message.to_lowercase().contains(words))
                    );
                    return if is_denied {
                        InstallState::PermissionDenied
                    } else {
                        InstallState::Unknown
                    };
                }
            };
            let is_here = answer
                .get("value")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|app| {
                    app.pointer("/teamsApp/externalId").and_then(Value::as_str) == Some(client_id)
                });
            if is_here {
                return InstallState::Installed;
            }
            next = self.next_graph_page(&answer);
            // A next page that is not Graph's is not followed: the app may be on it.
            if next.is_none()
                && answer
                    .get("@odata.nextLink")
                    .and_then(Value::as_str)
                    .is_some_and(|link| !link.is_empty())
            {
                return InstallState::Unknown;
            }
        }
        InstallState::Unknown
    }

    /// The Bot Framework token of this deployment's bot.
    pub(crate) async fn bot_token(&self) -> Result<String, TeamsError> {
        self.teams.get_bot_access_token(&self.teams_app).await
    }

    /// What a Teams post needs of the connection, or why it cannot be made
    /// (`sendAdaptiveCardToChannel`'s checks, in Node's order).
    pub(super) fn assert_can_post_in_teams(&self, auth: &ProjectAuth) -> Result<(), String> {
        let has = |value: Option<&str>| value.is_some_and(|value| !value.trim().is_empty());
        if auth.misc_data.is_null() {
            return Err("Microsoft Teams integration not found for this project".to_string());
        }
        if !has(auth.misc_data.get("botId").and_then(Value::as_str)) {
            return Err("Bot ID not found in Microsoft Teams integration".to_string());
        }
        if !has(Some(&auth.workspace_project_id)) {
            return Err("Tenant ID not found in Microsoft Teams integration".to_string());
        }
        if !self.has_teams_app() {
            return Err(TeamsError::NoApp.to_string());
        }
        Ok(())
    }

    /// Posts the cards in a channel as the bot (`sendAdaptiveCardToChannel`), in the thread the
    /// post answers there, or in the channel itself when that is gone: their activities, and
    /// whether the thread was gone, or why Microsoft Teams did not take them.
    pub(super) async fn post_cards_in_teams_channel(
        &self,
        project_id: Uuid,
        auth: &ProjectAuth,
        team_id: &str,
        channel: &Channel,
        cards: &[TeamsCard],
        post: &BotPost<'_>,
    ) -> Result<(PostedParts, bool), NotPosted> {
        // OneUptime's own words for a refusal, read as Microsoft's within them say it.
        let said = |reason: String| {
            let refusal = of_microsoft_teams_words(&reason);
            NotPosted::refused(reason, refusal)
        };
        self.assert_can_post_in_teams(auth)?;
        let membership = channel.membership_type.as_deref();
        if membership == Some("shared") {
            return Err(said(format!("\"{}\" is a shared channel, and Microsoft Teams does not allow bots to post in shared channels. Please pick a standard or private channel instead.", channel.name)));
        }
        let installed = installed_teams(&auth.misc_data)
            .into_iter()
            .find(|team| team.graph_team_id == team_id);
        let mut state = InstallState::Installed;
        if installed.is_none() {
            state = self
                .is_app_installed_in_team(project_id, auth, team_id)
                .await;
            if state == InstallState::NotInstalled {
                return Err(said(bot_not_in_team_message(&channel.name, membership)));
            }
        }
        let stored_url = installed
            .as_ref()
            .map(|team| team.service_url.as_str())
            .filter(|url| !url.is_empty());
        let thread = post.thread_in(&channel.id);
        let place = thread.map_or_else(
            || channel.id.clone(),
            |root| teams_thread_of(&channel.id, root),
        );
        let mut is_thread_gone = false;
        let mut sent = self.send_cards(stored_url, &place, cards, post.text).await;
        if thread.is_some() && sent.as_ref().is_err_and(is_teams_message_gone) {
            is_thread_gone = true;
            sent = self
                .send_cards(stored_url, &channel.id, cards, post.text)
                .await;
        }
        match sent {
            Ok(parts) => Ok((parts, is_thread_gone)),
            Err(err) => {
                let is_roster = matches!(
                    &err,
                    TeamsError::Api { status_code, message, .. }
                        if microsoft_teams_family(Some(*status_code), "", message)
                            == MICROSOFT_TEAMS_REFUSALS.first()
                );
                if !is_roster {
                    return Err(NotPosted::refused(
                        describe_teams_error(&err),
                        of_microsoft_teams(&err, true),
                    ));
                }
                // An install recorded here can be stale: asked again before it is worded.
                if installed.is_some() {
                    state = self
                        .is_app_installed_in_team(project_id, auth, team_id)
                        .await;
                }
                if state == InstallState::NotInstalled {
                    return Err(said(bot_not_in_team_message(&channel.name, membership)));
                }
                Err(said(roster_rejection_message(
                    &channel.name,
                    membership,
                    state,
                    &err,
                )))
            }
        }
    }

    /// Posts the cards in a chat OneUptime's app was added to (`sendAdaptiveCardToChat`).
    pub(super) async fn post_cards_in_teams_chat(
        &self,
        auth: &ProjectAuth,
        chat_id: &str,
        cards: &[TeamsCard],
        text: Option<&str>,
    ) -> Result<PostedParts, NotPosted> {
        self.assert_can_post_in_teams(auth)?;
        let Some(chat) = chat_of(&auth.misc_data, chat_id) else {
            return Err("This chat is not connected to OneUptime. Please add the OneUptime app to the chat in Microsoft Teams and try again.".to_string().into());
        };
        let stored_url = chat
            .get("serviceUrl")
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty());
        let conversation = chat
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .unwrap_or(chat_id);
        self.send_cards(stored_url, conversation, cards, text)
            .await
            .map_err(|err| {
                NotPosted::refused(describe_teams_error(&err), of_microsoft_teams(&err, true))
            })
    }

    /// Sends cards to a conversation, each with the images it shows, or with their alt text when
    /// Microsoft Teams does not take them (`sendCardShowingImagesIfTeamsTakesThem`).
    pub(super) async fn send_cards(
        &self,
        stored_url: Option<&str>,
        conversation_id: &str,
        cards: &[TeamsCard],
        text: Option<&str>,
    ) -> Result<PostedParts, TeamsError> {
        let service_url = self.teams.service_url_of(stored_url)?;
        let token = self.bot_token().await?;
        let mut parts = PostedParts::default();
        for card in cards {
            let send = |card| {
                self.teams
                    .send_card(&service_url, conversation_id, &token, card, text)
            };
            let sent = match send(&card.shown).await {
                Err(err)
                    if card.shown != card.without_images && err.may_be_refused_for_images() =>
                {
                    send(&card.without_images).await
                }
                sent => sent,
            };
            parts.add(sent?);
        }
        Ok(parts)
    }
}
