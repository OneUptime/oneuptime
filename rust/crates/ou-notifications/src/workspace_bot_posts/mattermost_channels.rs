//! A channel of a project's Mattermost server, by what a person typed: its id, its handle, as in
//! `~incidents`, or the name it is shown by, as in "Incidents"; and a post in it.

use super::*;

/// A project's bot on its Mattermost server.
#[async_trait]
pub trait MattermostBot: Send + Sync {
    /// What the server answers to a call of `path` with `body` as its JSON.
    ///
    /// # Errors
    ///
    /// Its refusal, or why it did not answer.
    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ServerError>;
}

/// A channel of a project's Mattermost server that its bot posts in.
#[derive(Debug, Clone)]
pub struct MattermostChannel(Channel);

impl MattermostChannel {
    /// The channel that `typed` names, by its id or by a name, which is looked for in the
    /// connection's default team first, then in the bot's other ones. None when the bot can see no
    /// channel of that name.
    ///
    /// # Errors
    ///
    /// Why the server could not say.
    pub async fn find(
        bot: &dyn MattermostBot,
        typed: &str,
        default_team_id: Option<&str>,
    ) -> Result<Option<Self>, ServerError> {
        let name = typed.trim().trim_start_matches(['#', '~']).trim();
        if !is_mattermost_id(name) {
            let found = find_channel(bot, name, None, default_team_id).await?;
            return Ok(found.map(Self));
        }
        let read = bot
            .call(Method::GET, &format!("/api/v4/channels/{name}"), None)
            .await;
        let read = match read {
            Ok(channel) => mattermost_channel(&channel),
            // The bot may not read a channel it is not in: posting there says why not.
            Err(error) if error.status.is_some() => None,
            Err(error) => return Err(error),
        };
        Ok(Some(Self(read.unwrap_or_else(|| Channel::new(name, name)))))
    }

    /// Its id.
    pub fn id(&self) -> &str {
        &self.0.id
    }

    /// The team it is in: none for a direct message, or when the server did not say.
    pub fn team_id(&self) -> Option<&str> {
        self.0.team_id.as_deref()
    }

    /// Whether it is a direct or group message, which belongs to no team.
    pub fn is_direct(&self) -> bool {
        matches!(self.0.membership_type.as_deref(), Some("D" | "G"))
    }

    /// Posts `message` in it, joining it first when it is a public one the bot is not in: the
    /// post's id, where the server said it.
    ///
    /// # Errors
    ///
    /// Why the server did not take the message.
    pub async fn post(
        &self,
        bot: &dyn MattermostBot,
        message: &Value,
    ) -> Result<Option<String>, ServerError> {
        let sent = send_in_channel(bot, &self.0, message, None).await?;
        Ok(post_id_of(&sent))
    }
}

/// Posts in a channel, joining it first when it is a public one the bot is not in
/// (`postInChannel`): the post.
pub(super) async fn post_in_channel(
    bot: &dyn MattermostBot,
    channel: &Channel,
    message: &Value,
    thread: Option<&str>,
) -> Result<String, ServerError> {
    let sent = send_in_channel(bot, channel, message, thread).await?;
    post_id_of(&sent).ok_or_else(|| ServerError {
        status: None,
        code: String::new(),
        message: "Mattermost answered with a post OneUptime could not read.".to_string(),
    })
}

/// The id of a post that the server took.
fn post_id_of(sent: &Value) -> Option<String> {
    sent.get("id")
        .and_then(Value::as_str)
        .filter(|id| is_mattermost_id(id))
        .map(str::to_string)
}

/// Posts in a channel as [`post_in_channel`] does: what the server answered.
async fn send_in_channel(
    bot: &dyn MattermostBot,
    channel: &Channel,
    message: &Value,
    thread: Option<&str>,
) -> Result<Value, ServerError> {
    let mut post = message.clone();
    post["channel_id"] = json!(channel.id);
    if let Some(thread) = thread.filter(|thread| is_mattermost_id(thread)) {
        post["root_id"] = json!(thread);
    }
    let send = || bot.call(Method::POST, "/api/v4/posts", Some(&post));
    match send().await {
        Err(mut err) if err.status == Some(403) => {
            if channel.membership_type.as_deref() != Some("O") {
                err.message = format!("OneUptime's bot is not a member of the private Mattermost channel {}. Add the bot to the channel in Mattermost, then try again.", channel.name);
                return Err(err);
            }
            join_channel(bot, &channel.id).await?;
            send().await
        }
        sent => sent,
    }
}

/// Adds the bot itself to a public channel (`joinChannel`).
async fn join_channel(bot: &dyn MattermostBot, channel_id: &str) -> Result<(), ServerError> {
    let me = bot.call(Method::GET, "/api/v4/users/me", None).await?;
    let member = json!({ "user_id": me.get("id").and_then(Value::as_str).unwrap_or_default() });
    let members = format!("/api/v4/channels/{}/members", encode(channel_id));
    bot.call(Method::POST, &members, Some(&member)).await?;
    Ok(())
}

/// The teams the bot is a member of, by id (`getTeamsOfBot`).
pub(super) async fn teams_of_bot(bot: &dyn MattermostBot) -> Result<Vec<String>, ServerError> {
    let teams = bot
        .call(Method::GET, "/api/v4/users/me/teams", None)
        .await?;
    Ok(teams
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|team| team.get("id").and_then(Value::as_str))
        .filter(|id| is_mattermost_id(id))
        .map(str::to_string)
        .collect())
}

/// A channel of one team by its handle, none when the bot can see none of that name.
async fn channel_by_handle(
    bot: &dyn MattermostBot,
    team_id: &str,
    handle: &str,
) -> Result<Option<Channel>, ServerError> {
    let path = format!("/api/v4/teams/{team_id}/channels/name/{handle}");
    match bot.call(Method::GET, &path, None).await {
        Ok(channel) => Ok(mattermost_channel(&channel)),
        Err(err) if matches!(err.status, Some(403 | 404)) => Ok(None),
        Err(err) => Err(err),
    }
}

/// The channel of a team shown by that name: its public ones, and the private ones the bot is in
/// (`listChannels`).
async fn channel_by_display_name(
    bot: &dyn MattermostBot,
    team_id: &str,
    name: &str,
) -> Result<Option<Channel>, ServerError> {
    let is_named = |channel: &Value| {
        let text = |key: &str| channel.get(key).and_then(Value::as_str).unwrap_or_default();
        matches!(text("type"), "O" | "P")
            && (text("name") == name || text("display_name").to_lowercase() == name)
    };
    let mut paths: Vec<String> = (0..MATTERMOST_MAX_CHANNEL_PAGES)
        .map(|page| {
            format!("/api/v4/teams/{team_id}/channels?page={page}&per_page={MATTERMOST_CHANNELS_PER_PAGE}")
        })
        .collect();
    paths.push(format!("/api/v4/users/me/teams/{team_id}/channels"));
    let mut is_listed = false;
    for (at, path) in paths.iter().enumerate() {
        // The listing ends at its first short page; the bot's own channels come last.
        if is_listed && at + 1 < paths.len() {
            continue;
        }
        let page = bot.call(Method::GET, path, None).await?;
        let channels = page.as_array().map(Vec::as_slice).unwrap_or_default();
        if let Some(found) = channels.iter().find(|channel| is_named(channel)) {
            return Ok(mattermost_channel(found));
        }
        is_listed = is_listed || channels.len() < MATTERMOST_CHANNELS_PER_PAGE;
    }
    Ok(None)
}

/// A channel by its handle or its display name (`findChannelByName`): in the team named and only
/// there, else in the connection's default team first, then in the bot's other ones.
pub(super) async fn find_channel(
    bot: &dyn MattermostBot,
    channel_name: &str,
    team_id: Option<&str>,
    default_team_id: Option<&str>,
) -> Result<Option<Channel>, ServerError> {
    let typed = channel_name.trim();
    let typed = typed.strip_prefix(['#', '~']).unwrap_or(typed);
    if typed.is_empty() {
        return Ok(None);
    }
    let handle = typed.to_lowercase();
    let named = team_id.map(str::trim).filter(|id| is_mattermost_id(id));
    let first = named
        .or_else(|| default_team_id.filter(|id| is_mattermost_id(id)))
        .map(str::to_string);
    let mut teams: Vec<String> = first.iter().cloned().collect();
    if is_mattermost_channel_name(&handle) {
        for team in &teams {
            if let Some(channel) = channel_by_handle(bot, team, &handle).await? {
                return Ok(Some(channel));
            }
        }
    }
    if named.is_none() {
        for team in teams_of_bot(bot).await? {
            if teams.contains(&team) {
                continue;
            }
            if is_mattermost_channel_name(&handle) {
                if let Some(channel) = channel_by_handle(bot, &team, &handle).await? {
                    return Ok(Some(channel));
                }
            }
            teams.push(team);
        }
    }
    // The first team refused the bot its channels: one it was taken out of. What Mattermost
    // answered is kept with OneUptime's words for it, so the rule's channel is marked for it.
    let mut first_refusal: Option<ServerError> = None;
    for team in &teams {
        match channel_by_display_name(bot, team, &handle).await {
            Ok(Some(channel)) => return Ok(Some(channel)),
            Ok(None) => {}
            // A team the bot was taken out of refuses it its channels.
            Err(err) if err.status == Some(403) && Some(team) == first.as_ref() => {
                let is_out = teams_of_bot(bot)
                    .await
                    .is_ok_and(|teams| !teams.contains(team));
                if !is_out {
                    return Err(err);
                }
                first_refusal = Some(err);
            }
            Err(err) => return Err(err),
        }
    }
    if let Some(refusal) = first_refusal {
        let message = if named.is_some() {
            format!("OneUptime's bot is not a member of the Mattermost team chosen for the channel {typed}, so it cannot look for the channel there. Add the bot to that team in Mattermost, or choose another team, then try again.")
        } else {
            format!("OneUptime's bot is no longer a member of the project's default Mattermost team, so it cannot look for the channel {typed} there, and its other teams do not have it. Add the bot back to that team in Mattermost, then try again.")
        };
        return Err(ServerError { message, ..refusal });
    }
    Ok(None)
}
