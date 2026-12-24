use super::*;
use crate::another_try::{AnotherTry, NotSent};
use crate::smtp_egress::SystemResolver;
use crate::tries::{asked_wait, Failure, NotDone, Tries, WayOut};
use crate::webhook_target::{
    allowed_webhook_target, MATRIX_HOMESERVER_ADDRESS, MATTERMOST_SERVER_ADDRESS,
};
use ou_http_kit::{read_answer, PinnedRequestError};
use ou_runtime::job_places::WaitsOutside;
use reqwest::StatusCode;

/// How much of an answer of a project's own chat server is read, in MB.
const MAX_ANSWER_MB: usize = 8;

/// The ends of the addresses where a second request changes nothing more: whoever is in a channel
/// is not added to it again, and two people have one direct message channel.
const ENDS_THE_SAME_TWICE: [&str; 4] = ["/members", "/channels/direct", "/invite", "/leave"];

/// When a call of a project's own chat server is made again. A message to a Matrix room goes out
/// under an id of its own, with a PUT: the room has it once however often it is sent.
fn tries_of(method: &Method, path: &str) -> Tries {
    let ends_the_same =
        *method != Method::POST || ENDS_THE_SAME_TWICE.iter().any(|end| path.ends_with(end));
    if ends_the_same {
        WayOut::OwnChatRequest.tries()
    } else {
        WayOut::OwnChatPost.tries()
    }
}

/// What a project's own Mattermost or Matrix server answered: its JSON, or null where the answer
/// is none. One that broke off is none either, unless it is what was asked for (`is_read`): a
/// message whose status says that it was taken was sent.
///
/// # Errors
///
/// That the answer was too much to read, or broke off, in words for whoever asked for it.
async fn chat_server_answer(
    workspace_type: WorkspaceType,
    is_read: bool,
    response: reqwest::Response,
) -> Result<Value, NotDone<ServerError>> {
    let server = workspace_display_name(workspace_type);
    let is_missed = is_read && response.status().is_success();
    let read = read_answer(response, MAX_ANSWER_MB * 1024 * 1024);
    let (failure, message) = match read.outside().await {
        Ok(body) => return Ok(serde_json::from_slice(&body).unwrap_or_default()),
        Err(PinnedRequestError::TooLarge { .. }) => (None, format!(
            "{server}'s answer was larger than {MAX_ANSWER_MB}\u{a0}MB, so it was not read."
        )),
        Err(PinnedRequestError::TooManyValues { megabytes, .. }) => (None, format!(
            "The values of {server}'s answer take more than {megabytes}\u{a0}MB of memory, so it was not read."
        )),
        Err(_) if is_missed => (
            Some(Failure::Unanswered),
            format!("The {server} server's answer broke off."),
        ),
        Err(_) => return Ok(Value::Null),
    };
    Err(NotDone::after(failure, ServerError::unanswered(message)))
}

/// One call of the API of a project's Mattermost or Matrix server: `server_url + path` and
/// `resolved_ips` are validated against `ssrf_policy`, it goes to `resolved_ips` alone, and no
/// redirect is followed.
pub(super) struct PinnedServerCall<'a> {
    pub(super) workspace_type: WorkspaceType,
    pub(super) method: Method,
    pub(super) server_url: &'a str,
    pub(super) path: &'a str,
    pub(super) token: &'a str,
    pub(super) body: Option<&'a Value>,
    pub(super) resolved_ips: Vec<IpAddr>,
}

/// The call, made once.
pub(super) async fn call_pinned_server(
    ssrf_policy: &SsrfPolicy,
    call: &PinnedServerCall<'_>,
) -> Result<Value, NotDone<ServerError>> {
    let PinnedServerCall {
        workspace_type,
        ref method,
        server_url,
        path,
        token,
        body,
        ref resolved_ips,
    } = *call;
    let base = server_url.trim_end_matches('/');
    let full_url = format!("{base}{path}");
    let refused = |message: String| NotDone::for_good(ServerError::unanswered(message));
    let validated = ssrf_policy
        .validate_url_and_ips(&full_url, resolved_ips)
        .map_err(|err| refused(err.to_string()))?;
    if matches!(validated.host(), Some(Host::Domain(_))) && resolved_ips.is_empty() {
        return Err(refused(
            "outbound target blocked by SSRF policy: domain has no resolved IP addresses"
                .to_owned(),
        ));
    }
    let builder = trusting_process_roots(Client::builder())
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(30));
    let client = pinned_client(builder, &validated, resolved_ips.clone())
        .build()
        .map_err(|err| refused(format!("Failed to build HTTP client: {err}")))?;
    let mut request = client.request(method.clone(), validated).bearer_auth(token);
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request.send().outside().await.map_err(|err| {
        let failure = Failure::of_error(&err);
        let message = format!(
            "The {} server did not answer: {}",
            workspace_display_name(workspace_type),
            err.without_url()
        );
        NotDone::after(failure, ServerError::unanswered(message))
    })?;
    let status = response.status();
    let asked = asked_wait(response.headers());
    let answer = chat_server_answer(workspace_type, *method == Method::GET, response).await?;
    let asked = asked.or_else(|| {
        // An older Matrix server says it in the body alone.
        let milliseconds = answer.get("retry_after_ms")?.as_u64()?;
        Some(Duration::from_millis(milliseconds))
    });
    answer_or_refusal(workspace_type, status, answer, token).map_err(|error| NotDone {
        error,
        failure: Failure::of_status(status.as_u16()),
        asked_wait: asked,
    })
}

/// What a Mattermost or Matrix server answered with `status`, or its refusal in words for whoever
/// asked it: without the bot's `token`, whatever the server says back.
fn answer_or_refusal(
    workspace_type: WorkspaceType,
    status: StatusCode,
    answer: Value,
    token: &str,
) -> Result<Value, ServerError> {
    if status.is_success() {
        return Ok(answer);
    }
    let text = |key: &str| {
        answer
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            // The token is never said back, whatever the server echoes.
            .replace(token, "[REDACTED]")
    };
    let status = status.as_u16();
    let (code, message) = if workspace_type == WorkspaceType::Matrix {
        let code = text("errcode");
        let message = describe_matrix_refusal(Some(status), &code, &text("error"));
        (code, message)
    } else {
        let code = text("id");
        let message = describe_mattermost_refusal(Some(status), &code, &text("message"));
        (code, message)
    };
    Err(ServerError {
        status: Some(status),
        code,
        message,
    })
}

/// A project's Mattermost server, for a message to one person: every call goes to `addresses`,
/// which the outbound policy let through when the server's name was looked up.
pub struct CheckedMattermostServer {
    pub url: String,
    pub token: String,
    pub addresses: Vec<IpAddr>,
}

/// Without the bot's token.
impl std::fmt::Debug for CheckedMattermostServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckedMattermostServer")
            .field("url", &self.url)
            .field("addresses", &self.addresses)
            .finish_non_exhaustive()
    }
}

impl CheckedMattermostServer {
    /// One call to the server's API as the project's bot, made again while the server is away.
    ///
    /// # Errors
    ///
    /// Why it failed, worded as for a post in a channel, and whether it may work another time.
    pub async fn call(
        &self,
        policy: &SsrfPolicy,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, NotSent> {
        let call = PinnedServerCall {
            workspace_type: WorkspaceType::Mattermost,
            method,
            server_url: &self.url,
            path,
            token: &self.token,
            body,
            resolved_ips: self.addresses.clone(),
        };
        tries_of(&call.method, path)
            .run(|| call_pinned_server(policy, &call))
            .await
            .map_err(|not_done| NotSent {
                another_try: match (not_done.failure, not_done.error.status) {
                    (Some(failure), _) => AnotherTry::after(failure),
                    (None, Some(_)) => AnotherTry::Never,
                    // An answer that was not read.
                    (None, None) => AnotherTry::Seldom,
                },
                why: not_done.error.message,
            })
    }
}

impl WorkspaceBotPosts {
    // ----------------------------------------------------------- Mattermost

    /// One call to a project's Mattermost or Matrix server, with full DNS-pinned SSRF enforcement,
    /// made again while the server is away ([`tries_of`]).
    pub(crate) async fn call_server(
        &self,
        workspace_type: WorkspaceType,
        method: Method,
        server_url: &str,
        path: &str,
        token: &str,
        body: Option<&Value>,
    ) -> Result<Value, ServerError> {
        let ask = || self.ask_server(workspace_type, &method, server_url, path, token, body);
        let answered = tries_of(&method, path).run(ask).await;
        answered.map_err(|not_done| not_done.error)
    }

    /// The same for somebody who waits on a page for the answer: made once.
    pub(crate) async fn call_server_once(
        &self,
        workspace_type: WorkspaceType,
        method: Method,
        server_url: &str,
        path: &str,
        token: &str,
        body: Option<&Value>,
    ) -> Result<Value, ServerError> {
        let answered = self.ask_server(workspace_type, &method, server_url, path, token, body);
        answered.await.map_err(|not_done| not_done.error)
    }

    /// The call, made once, to the addresses that the server has now.
    async fn ask_server(
        &self,
        workspace_type: WorkspaceType,
        method: &Method,
        server_url: &str,
        path: &str,
        token: &str,
        body: Option<&Value>,
    ) -> Result<Value, NotDone<ServerError>> {
        let base = server_url.trim_end_matches('/');
        let full_url = format!("{base}{path}");
        let called = if workspace_type == WorkspaceType::Matrix {
            MATRIX_HOMESERVER_ADDRESS
        } else {
            MATTERMOST_SERVER_ADDRESS
        };
        let (_, resolved_ips) =
            allowed_webhook_target(&self.ssrf_policy, &SystemResolver, called, &full_url)
                .outside()
                .await
                .map_err(|refusal| {
                    NotDone::from(refusal).map(|it| ServerError::unanswered(it.words))
                })?;
        let call = PinnedServerCall {
            workspace_type,
            method: method.clone(),
            server_url,
            path,
            token,
            body,
            resolved_ips,
        };
        call_pinned_server(&self.ssrf_policy, &call).await
    }

    pub(super) async fn post_in_mattermost(
        &self,
        auth: &ProjectAuth,
        post: &BotPost<'_>,
        posts: &mut WorkspaceChannelPosts<'_>,
    ) -> Result<BotPostResponse, NotPosted> {
        let server = mattermost_server(auth)?;
        let mut response = BotPostResponse::default();
        let mut channels: Vec<Channel> = Vec::new();
        for name in post.channel_names {
            match self
                .find_mattermost_channel(&server, name, post.team_id)
                .await
            {
                Ok(Some(channel)) => channels.push(channel),
                // The rule's channel takes none of its posts (#13055), as Slack's (#12939).
                Ok(None) => {
                    posts.record_channel_not_found(None);
                    response.refused(
                        "",
                        name,
                        channel_not_found_reason(WorkspaceType::Mattermost, name),
                        Some(PostRefusal::of_channel("channel_not_found")),
                    );
                }
                Err(err) => {
                    posts.record_channel_not_found(None);
                    let refusal = of_mattermost(err.status, &err.code);
                    response.refused("", name, err.message, refusal);
                }
            }
        }
        for id in post.channel_ids {
            let read = self
                .call_server(
                    WorkspaceType::Mattermost,
                    Method::GET,
                    &server.url,
                    &format!("/api/v4/channels/{}", encode(id)),
                    &server.token,
                    None,
                )
                .await;
            match read.map(|channel| mattermost_channel(&channel)) {
                Ok(Some(channel)) => channels.push(channel),
                Ok(None) => {
                    posts.record_channel_not_found(Some(id));
                    response.error(
                        id,
                        id,
                        "Mattermost answered with a channel OneUptime could not read.".to_string(),
                    );
                }
                Err(err) => {
                    posts.record_channel_not_found(Some(id));
                    let refusal = of_mattermost(err.status, &err.code);
                    response.refused(id, id, err.message, refusal);
                }
            }
        }
        let signing_key = self.mattermost_signing_key().await;
        let interactive_url = format!("{}/mattermost/interactive", self.interactive_api_base);
        let mut posted_in: Vec<String> = Vec::new();
        for channel in channels {
            if !post.goes_to(&channel) || posted_in.contains(&channel.id) {
                continue;
            }
            posted_in.push(channel.id.clone());
            let effective_team = channel
                .team_id
                .as_deref()
                .or(server.team_id.as_deref())
                .unwrap_or("");
            let dm_channel = matches!(channel.membership_type.as_deref(), Some("D" | "G"))
                .then_some(channel.id.as_str());
            let signing = signing_key.as_deref().map(|key| MattermostSigning {
                team_id: effective_team,
                channel_id: dm_channel,
                interactive_url: &interactive_url,
                token_signing_key: key,
            });
            let message = mattermost_post(post.blocks, post.mentions, post.text, signing.as_ref());
            let mut attempt = posts.start_post();
            let thread = post.thread_in(&channel.id);
            let mut is_thread_gone = false;
            let mut posted = self
                .post_in_mattermost_channel(&server, &channel, &message, thread)
                .await;
            if thread.is_some() && posted.as_ref().is_err_and(ServerError::is_thread_gone) {
                is_thread_gone = true;
                posted = self
                    .post_in_mattermost_channel(&server, &channel, &message, None)
                    .await;
            }
            match posted {
                Ok(id) => {
                    attempt.end(DeliveryOutcome::Sent);
                    let mut parts = PostedParts::default();
                    parts.add(id);
                    response.posted(&channel, &parts, is_thread_gone);
                }
                Err(err) => {
                    attempt.end(DeliveryOutcome::Failed);
                    let refusal = of_mattermost(err.status, &err.code);
                    response.refused(&channel.id, &channel.name, err.message, refusal);
                }
            }
        }
        Ok(response)
    }

    /// Posts in a Mattermost channel, joining it first when it is a public one the bot is not in
    /// (`postInChannel`): the post.
    pub(super) async fn post_in_mattermost_channel(
        &self,
        server: &MattermostServer,
        channel: &Channel,
        message: &Value,
        thread: Option<&str>,
    ) -> Result<String, ServerError> {
        let mut post = message.clone();
        post["channel_id"] = json!(channel.id);
        if let Some(thread) = thread.filter(|thread| is_mattermost_id(thread)) {
            post["root_id"] = json!(thread);
        }
        let send = || {
            self.call_server(
                WorkspaceType::Mattermost,
                Method::POST,
                &server.url,
                "/api/v4/posts",
                &server.token,
                Some(&post),
            )
        };
        let sent = match send().await {
            Err(mut err) if err.status == Some(403) => {
                if channel.membership_type.as_deref() != Some("O") {
                    err.message = format!("OneUptime's bot is not a member of the private Mattermost channel {}. Add the bot to the channel in Mattermost, then try again.", channel.name);
                    return Err(err);
                }
                self.join_mattermost_channel(server, &channel.id).await?;
                send().await?
            }
            sent => sent?,
        };
        sent.get("id")
            .and_then(Value::as_str)
            .filter(|id| is_mattermost_id(id))
            .map(str::to_string)
            .ok_or_else(|| ServerError {
                status: None,
                code: String::new(),
                message: "Mattermost answered with a post OneUptime could not read.".to_string(),
            })
    }

    /// Adds the bot itself to a public Mattermost channel (`joinChannel`).
    pub(super) async fn join_mattermost_channel(
        &self,
        server: &MattermostServer,
        channel_id: &str,
    ) -> Result<(), ServerError> {
        let call = |method: Method, path: String, body: Option<Value>| async move {
            self.call_server(
                WorkspaceType::Mattermost,
                method,
                &server.url,
                &path,
                &server.token,
                body.as_ref(),
            )
            .await
        };
        let bot = call(Method::GET, "/api/v4/users/me".to_string(), None).await?;
        call(
            Method::POST,
            format!("/api/v4/channels/{}/members", encode(channel_id)),
            Some(json!({ "user_id": bot.get("id").and_then(Value::as_str).unwrap_or_default() })),
        )
        .await
        .map(|_| ())
    }

    /// The teams the bot is a member of, by id (`getTeamsOfBot`).
    pub(super) async fn mattermost_teams_of_bot(
        &self,
        server: &MattermostServer,
    ) -> Result<Vec<String>, ServerError> {
        let teams = self
            .call_server(
                WorkspaceType::Mattermost,
                Method::GET,
                &server.url,
                "/api/v4/users/me/teams",
                &server.token,
                None,
            )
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
    pub(super) async fn mattermost_channel_by_handle(
        &self,
        server: &MattermostServer,
        team_id: &str,
        handle: &str,
    ) -> Result<Option<Channel>, ServerError> {
        match self
            .call_server(
                WorkspaceType::Mattermost,
                Method::GET,
                &server.url,
                &format!("/api/v4/teams/{team_id}/channels/name/{handle}"),
                &server.token,
                None,
            )
            .await
        {
            Ok(channel) => Ok(mattermost_channel(&channel)),
            Err(err) if matches!(err.status, Some(403 | 404)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// The channel of a team shown by that name: its public ones, and the private ones the bot
    /// is in (`listChannels`).
    pub(super) async fn mattermost_channel_by_display_name(
        &self,
        server: &MattermostServer,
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
            let page = self
                .call_server(
                    WorkspaceType::Mattermost,
                    Method::GET,
                    &server.url,
                    path,
                    &server.token,
                    None,
                )
                .await?;
            let channels = page.as_array().map(Vec::as_slice).unwrap_or_default();
            if let Some(found) = channels.iter().find(|channel| is_named(channel)) {
                return Ok(mattermost_channel(found));
            }
            is_listed = is_listed || channels.len() < MATTERMOST_CHANNELS_PER_PAGE;
        }
        Ok(None)
    }

    /// A Mattermost channel by its handle, as in `~incidents`, or its display name, as in
    /// "Incidents" (`findChannelByName`): in the team named and only there, else in the
    /// connection's default team first, then in the bot's other ones.
    pub(super) async fn find_mattermost_channel(
        &self,
        server: &MattermostServer,
        channel_name: &str,
        team_id: Option<&str>,
    ) -> Result<Option<Channel>, ServerError> {
        let typed = channel_name.trim();
        let typed = typed.strip_prefix(['#', '~']).unwrap_or(typed);
        if typed.is_empty() {
            return Ok(None);
        }
        let handle = typed.to_lowercase();
        let named = team_id.map(str::trim).filter(|id| is_mattermost_id(id));
        let first = named
            .map(str::to_string)
            .or_else(|| server.team_id.clone().filter(|id| is_mattermost_id(id)));
        let mut teams: Vec<String> = first.iter().cloned().collect();
        if is_mattermost_channel_name(&handle) {
            for team in &teams {
                if let Some(channel) = self
                    .mattermost_channel_by_handle(server, team, &handle)
                    .await?
                {
                    return Ok(Some(channel));
                }
            }
        }
        if named.is_none() {
            for team in self.mattermost_teams_of_bot(server).await? {
                if teams.contains(&team) {
                    continue;
                }
                if is_mattermost_channel_name(&handle) {
                    if let Some(channel) = self
                        .mattermost_channel_by_handle(server, &team, &handle)
                        .await?
                    {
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
            match self
                .mattermost_channel_by_display_name(server, team, &handle)
                .await
            {
                Ok(Some(channel)) => return Ok(Some(channel)),
                Ok(None) => {}
                // A team the bot was taken out of refuses it its channels.
                Err(err) if err.status == Some(403) && Some(team) == first.as_ref() => {
                    let is_out = self
                        .mattermost_teams_of_bot(server)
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

    // --------------------------------------------------------------- Matrix

    /// A room by its id, its alias or the name it is shown by among those the bot is in
    /// (`getWorkspaceChannelFromChannelName`); none when there is none.
    pub(super) async fn find_matrix_room(
        &self,
        auth: &ProjectAuth,
        name: &str,
    ) -> Result<Option<Channel>, ServerError> {
        let (homeserver, token) = matrix_server(auth).map_err(ServerError::unanswered)?;
        let target = name.trim();
        if target.is_empty() {
            return Err(ServerError::unanswered(
                "Matrix room name or room ID is required.".to_string(),
            ));
        }
        let get = |path: String| {
            let (homeserver, token) = (homeserver.clone(), token.clone());
            async move {
                self.call_server(
                    WorkspaceType::Matrix,
                    Method::GET,
                    &homeserver,
                    &path,
                    &token,
                    None,
                )
                .await
            }
        };
        let name_of = |room_id: String| {
            let path = format!(
                "/_matrix/client/v3/rooms/{}/state/m.room.name",
                encode(&room_id)
            );
            let read = get(path);
            async move {
                match read.await {
                    Ok(state) => Ok(state
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(str::to_string)),
                    // It has no name, or none that the bot may read.
                    Err(error) if !error.passes() => Ok(None),
                    Err(error) => Err(error),
                }
            }
        };
        if target.starts_with('!') {
            let shown = name_of(target.to_string()).await.ok().flatten();
            return Ok(Some(Channel::new(
                target,
                shown.as_deref().unwrap_or(target),
            )));
        }
        if target.starts_with('#') {
            match get(format!(
                "/_matrix/client/v3/directory/room/{}",
                encode(target)
            ))
            .await
            {
                Ok(answer) => {
                    if let Some(id) = answer
                        .get("room_id")
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                    {
                        return Ok(Some(Channel::new(id, target)));
                    }
                }
                Err(err) if err.status == Some(404) => {}
                Err(err) => return Err(err),
            }
        }
        let joined = get("/_matrix/client/v3/joined_rooms".to_string()).await?;
        let wanted = target.to_lowercase();
        for room_id in joined
            .get("joined_rooms")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let shown = name_of(room_id.to_string()).await?;
            if room_id.to_lowercase() == wanted
                || shown
                    .as_deref()
                    .is_some_and(|shown| shown.to_lowercase() == wanted)
            {
                return Ok(Some(Channel::new(
                    room_id,
                    shown.as_deref().unwrap_or(room_id),
                )));
            }
        }
        Ok(None)
    }

    pub(super) async fn post_in_matrix(
        &self,
        auth: &ProjectAuth,
        post: &BotPost<'_>,
        posts: &mut WorkspaceChannelPosts<'_>,
    ) -> Result<BotPostResponse, NotPosted> {
        let mut response = BotPostResponse::default();
        let message = matrix_message(post.blocks, post.mentions, post.text);
        let mut posted_in: Vec<String> = Vec::new();
        let targets = post
            .channel_ids
            .iter()
            .map(|id| (Some(id.as_str()), id.as_str()))
            .chain(post.channel_names.iter().map(|name| (None, name.as_str())));
        for (by_id, name) in targets {
            if by_id.is_some_and(|id| post.except_channel_ids.iter().any(|ex| ex == id)) {
                continue;
            }
            let room = match self.find_matrix_room(auth, name).await {
                Ok(Some(room)) => room,
                Ok(None) => {
                    posts.record_channel_not_found(by_id);
                    response.error(
                        "",
                        name,
                        channel_not_found_reason(WorkspaceType::Matrix, name),
                    );
                    continue;
                }
                Err(err) => {
                    posts.record_channel_not_found(by_id);
                    let refusal = of_matrix(err.status, &err.code);
                    response.refused("", name, err.message, refusal);
                    continue;
                }
            };
            if !post.goes_to(&room) || posted_in.contains(&room.id) {
                continue;
            }
            posted_in.push(room.id.clone());
            let mut attempt = posts.start_post();
            let thread = post
                .thread_in(&room.id)
                .filter(|event| event.starts_with('$'));
            let mut is_thread_gone = false;
            let mut posted = match thread {
                Some(root) => {
                    let mut reply = message.clone();
                    reply["m.relates_to"] = json!({
                        "rel_type": "m.thread",
                        "event_id": root,
                        "is_falling_back": true,
                        "m.in_reply_to": { "event_id": root }
                    });
                    self.send_matrix_event(auth, &room.id, &reply).await
                }
                None => self.send_matrix_event(auth, &room.id, &message).await,
            };
            if thread.is_some() && posted.as_ref().is_err_and(ServerError::is_gone) {
                is_thread_gone = true;
                posted = self.send_matrix_event(auth, &room.id, &message).await;
            }
            match posted {
                Ok(event) => {
                    attempt.end(DeliveryOutcome::Sent);
                    let mut parts = PostedParts::default();
                    parts.add(event);
                    response.posted(&room, &parts, is_thread_gone);
                }
                Err(err) => {
                    attempt.end(DeliveryOutcome::Failed);
                    let refusal = of_matrix(err.status, &err.code);
                    response.refused(&room.id, &room.name, err.message, refusal);
                }
            }
        }
        Ok(response)
    }

    /// Sends a message event in a Matrix room: the event.
    pub(super) async fn send_matrix_event(
        &self,
        auth: &ProjectAuth,
        room_id: &str,
        content: &Value,
    ) -> Result<String, ServerError> {
        let transaction = format!(
            "oneuptime-{}-{}",
            Utc::now().timestamp_millis(),
            Uuid::new_v4().simple()
        );
        let sent = self
            .call_matrix(
                auth,
                Method::PUT,
                &format!(
                    "/_matrix/client/v3/rooms/{}/send/m.room.message/{transaction}",
                    encode(room_id)
                ),
                Some(content),
            )
            .await?;
        Ok(sent
            .get("event_id")
            .and_then(Value::as_str)
            .filter(|event| !event.is_empty())
            .map_or(transaction, str::to_string))
    }

    /// One call to a project's Matrix homeserver.
    pub(super) async fn call_matrix(
        &self,
        auth: &ProjectAuth,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, ServerError> {
        let (homeserver, token) = matrix_server(auth).map_err(ServerError::unanswered)?;
        self.call_server(
            WorkspaceType::Matrix,
            method,
            &homeserver,
            path,
            &token,
            body,
        )
        .await
    }
}

/// A Microsoft Teams channel, as Microsoft Graph gives it.
pub(super) fn teams_channel(channel: &Value, team_id: &str) -> Channel {
    let text = |key: &str| channel.get(key).and_then(Value::as_str).unwrap_or_default();
    Channel {
        id: text("id").to_string(),
        name: text("displayName").to_string(),
        team_id: Some(team_id.to_string()),
        membership_type: channel
            .get("membershipType")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

/// A chat the connection keeps, by its id (`availableChats`).
pub(crate) fn chat_of<'a>(misc_data: &'a Value, chat_id: &str) -> Option<&'a Value> {
    misc_data
        .get("availableChats")
        .and_then(Value::as_object)?
        .get(chat_id)
        .filter(|chat| chat.is_object())
}

/// Why a rule's workspace of a Slack Enterprise organization cannot be posted in: OneUptime is
/// no longer added to it (`SlackOrganization.getNotAddedMessage`); none for a workspace it is
/// added to, for one before Slack listed any, or for a project connected to one workspace.
pub(super) fn slack_workspace_not_added_for(
    organization: Option<&organization::OrganizationConnection>,
    team_id: Option<&str>,
) -> Option<String> {
    let team_id = team_id.filter(|id| !id.is_empty())?;
    let organization = organization?;
    if organization::is_workspace_added(organization, team_id) {
        return None;
    }
    organization_not_added_message_for(organization, team_id)
}

/// `SlackOrganization.getNotAddedMessage`.
pub(super) fn organization_not_added_message_for(
    organization: &organization::OrganizationConnection,
    team_id: &str,
) -> Option<String> {
    let workspace = organization::workspace_name(organization, team_id);
    let name = if organization.enterprise_name.is_empty() {
        "your Slack Enterprise organization"
    } else {
        &organization.enterprise_name
    };
    Some(format!("OneUptime is no longer added to the {workspace} workspace of {name}. Add it again in Slack's organization settings, or pick another workspace on the rule."))
}

/// `MicrosoftTeamsUtil.getBotNotInTeamMessage`.
pub(super) fn bot_not_in_team_message(channel_name: &str, membership_type: Option<&str>) -> String {
    if membership_type == Some("private") {
        return format!("The OneUptime app is not installed in the private channel \"{channel_name}\". In Microsoft Teams, open the channel, click the \"...\" menu, then Manage channel > Apps > Add an app, and add OneUptime. Installing OneUptime in the parent team does not cover private channels.");
    }
    format!("The OneUptime app is not installed in the Microsoft Teams team that owns \"{channel_name}\". In Microsoft Teams, click the \"...\" next to the team name, then Manage team > Apps > More apps, and add OneUptime. Installing OneUptime for yourself or in a chat is not the same as adding it to the team. If a tile named OneUptime is already listed there, it is a different package — the app from the Teams store points at OneUptime Cloud's bot and will never accept posts from this deployment. Remove it, then upload the manifest from Project Settings > Workspace > Microsoft Teams, which is the only package built with this deployment's MICROSOFT_TEAMS_APP_CLIENT_ID.")
}

/// `MicrosoftTeamsUtil.getRosterRejectionMessage`.
pub(super) fn roster_rejection_message(
    channel_name: &str,
    membership_type: Option<&str>,
    state: InstallState,
    error: &TeamsError,
) -> String {
    let is_private = membership_type == Some("private");
    let first = if is_private {
        format!("\"{channel_name}\" is a private channel, which needs the app installed into the channel itself (channel \"...\" > Manage channel > Apps > Add an app) — a team-level install does not cover it")
    } else if state == InstallState::Installed {
        "the app installed in this team already matches this deployment's MICROSOFT_TEAMS_APP_CLIENT_ID, so the package is probably not the problem — the most likely remaining cause is the Azure Bot resource, below".to_string()
    } else {
        "the OneUptime app has not been added to this team (team \"...\" > Manage team > Apps > More apps), or the app that was added is a different package whose bot id is not this deployment's MICROSOFT_TEAMS_APP_CLIENT_ID".to_string()
    };
    let hint = match (state, is_private) {
        (InstallState::PermissionDenied, true) => format!(" OneUptime could not narrow this down because Microsoft Graph denied the installed-apps check: granting the {MICROSOFT_TEAMS_INSTALL_READ_PERMISSION} application permission to this deployment's app registration restores that check for team-level installs, though a private channel's own install still has to be confirmed in Microsoft Teams."),
        (InstallState::PermissionDenied, false) => format!(" OneUptime could not narrow this down because Microsoft Graph denied the installed-apps check: grant the {MICROSOFT_TEAMS_INSTALL_READ_PERMISSION} application permission to this deployment's app registration, re-grant admin consent, and try again to be told which cause it is."),
        _ => String::new(),
    };
    let said = match error {
        TeamsError::Api { message, .. } => serde_json::from_str::<Value>(message)
            .ok()
            .and_then(|body| {
                body.pointer("/error/message")
                    .or_else(|| body.get("message"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| message.clone()),
        other => other.to_string(),
    };
    let said = if said.trim().is_empty() {
        String::new()
    } else {
        format!(" Microsoft's response was: \"{said}\"")
    };
    format!("Microsoft Teams refused the message to \"{channel_name}\" because the OneUptime bot is not a member of that conversation. Likely causes: {first}; the Azure Bot resource for this deployment does not have the Microsoft Teams channel enabled.{hint}{said}")
}

/// A Mattermost channel, as the server gives it; none for one that cannot be read.
pub(super) fn mattermost_channel(channel: &Value) -> Option<Channel> {
    let text = |key: &str| {
        channel
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let id = text("id").filter(|id| is_mattermost_id(id))?;
    let mut read = Channel::new(id, text("name").unwrap_or(id));
    read.team_id = text("team_id").map(str::to_string);
    read.membership_type = text("type").map(str::to_string);
    Some(read)
}

pub(crate) fn mattermost_server(auth: &ProjectAuth) -> Result<MattermostServer, String> {
    let (url, token, team_id) = auth
        .mattermost_credentials()
        .ok_or_else(|| cannot_post_as_bot_reason(WorkspaceType::Mattermost, true))?;
    Ok(MattermostServer {
        url,
        token,
        team_id,
    })
}

pub(crate) fn matrix_server(auth: &ProjectAuth) -> Result<(String, String), String> {
    auth.matrix_credentials()
        .ok_or_else(|| cannot_post_as_bot_reason(WorkspaceType::Matrix, true))
}
