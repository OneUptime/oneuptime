use super::*;
use crate::no_answer::{message_not_reached, not_reached};
use crate::tries::{Failure, Tries, WayOut};
use crate::workspace_user_groups::teams::TeamsAppCredentials;
use reqwest::{RequestBuilder, Response};

/// Maximum cached Entra ID OAuth tokens kept per [`MicrosoftTeamsClient`] instance.
const MAX_TOKEN_CACHE_ENTRIES: usize = 2_048;
/// Maximum per-tenant refresh mutexes kept per [`MicrosoftTeamsClient`] instance.
const MAX_REFRESH_LOCK_ENTRIES: usize = 2_048;

/// The most pages of a conversation's members read, 500 on each: more than Teams lets into one.
const MOST_PAGES_OF_MEMBERS: usize = 100;

#[derive(Debug, Clone)]
pub(super) struct CachedToken {
    pub(super) access_token: String,
    pub(super) expires_at: Instant,
}

fn encode_uri_segment(segment: &str) -> String {
    utf8_percent_encode(segment.trim(), URI_COMPONENT).to_string()
}

/// A text of an answer; none when it is blank.
fn text_field(answer: &Value, name: &str) -> Option<String> {
    let text = answer.get(name)?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn prune_token_cache_map(cache: &mut HashMap<String, CachedToken>, now: Instant) {
    let cutoff = now + Duration::from_secs(TOKEN_REFRESH_BUFFER_SECS);
    cache.retain(|_, entry| entry.expires_at > cutoff);
    while cache.len() >= MAX_TOKEN_CACHE_ENTRIES {
        let Some(oldest_key) = cache
            .iter()
            .min_by_key(|(_, entry)| entry.expires_at)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        cache.remove(&oldest_key);
    }
}

fn prune_refresh_locks_map(
    locks: &mut HashMap<String, Arc<tokio::sync::Mutex<()>>>,
    active_tokens: &HashMap<String, CachedToken>,
) {
    locks.retain(|key, lock| {
        active_tokens.contains_key(key) || Arc::strong_count(lock) > 1 || lock.try_lock().is_err()
    });
    if locks.len() >= MAX_REFRESH_LOCK_ENTRIES {
        let excess = locks.len() - MAX_REFRESH_LOCK_ENTRIES + 1;
        let removable: Vec<String> = locks
            .iter()
            .filter(|(_, lock)| Arc::strong_count(lock) == 1 && lock.try_lock().is_ok())
            .take(excess)
            .map(|(k, _)| k.clone())
            .collect();
        for key in removable {
            locks.remove(&key);
        }
    }
}

/// Outcome of posting a proactive Adaptive Card activity to Microsoft Teams.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamsActivityResult {
    /// Teams activity ID returned by Bot Framework.
    pub activity_id: String,
    /// UTF-16 budget rung that succeeded (`40960`, `20480`, or `0`).
    pub budget_used: usize,
    /// True when inline images had to be stripped after HTTP 400/413.
    pub stripped_images: bool,
}

/// One proactive card send: where it goes, and what the card is built from.
pub(super) struct ProactiveCard<'a> {
    pub(super) service_url: String,
    pub(super) conversation_id: &'a str,
    pub(super) bot_token: &'a str,
    pub(super) title: &'a str,
    pub(super) markdown: &'a str,
    pub(super) buttons: &'a [TeamsCardButton],
    /// Who the Markdown mentions, as it writes them (`<at>Ana</at>`).
    pub(super) mentions: &'a [WorkspaceMention],
}

impl ProactiveCard<'_> {
    pub(super) fn card(&self, budget: usize, include_images: bool) -> Value {
        let mut card = build_adaptive_card_v15(
            self.title,
            self.markdown,
            self.buttons,
            budget,
            include_images,
        );
        let entities = mention_entities(self.markdown, self.mentions);
        if !entities.is_empty() {
            card["msteams"] = json!({ "entities": entities });
        }
        card
    }
}

/// The entities Teams reads a card's mentions by
/// (`WorkspaceMentions.getMicrosoftTeamsEntities`): one for each of `mentions` `markdown`
/// writes, once.
pub(super) fn mention_entities(markdown: &str, mentions: &[WorkspaceMention]) -> Vec<Value> {
    let mut seen: Vec<&str> = Vec::new();
    let mut entities = Vec::new();
    for mention in mentions {
        if seen.contains(&mention.text.as_str()) || !markdown.contains(&mention.text) {
            continue;
        }
        seen.push(&mention.text);
        entities.push(json!({
            "type": "mention",
            "text": mention.text,
            "mentioned": { "id": mention.workspace_user_id, "name": mention.name },
        }));
    }
    entities
}

/// Whether an Adaptive Card's body shows an `Image` element.
pub(super) fn card_has_image(card: &Value) -> bool {
    card["body"]
        .as_array()
        .is_some_and(|body| body.iter().any(|element| element["type"] == "Image"))
}

/// A Microsoft Teams team's Bot Connector details (`GET /v3/teams/{teamId}`, Node's
/// `BotFrameworkRouting.getTeamDetails`): its Microsoft Graph group id and display name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TeamsTeamDetails {
    /// The team's Microsoft Graph group id (`aadGroupId`).
    pub aad_group_id: Option<String>,
    /// The team's display name (`name`).
    pub name: Option<String>,
}

/// Somebody in a conversation, as the Bot Connector tells the bot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TeamsMember {
    /// Their id in Microsoft Entra, which a connected account is kept by.
    pub aad_object_id: Option<String>,
    pub email: Option<String>,
    pub name: Option<String>,
}

impl TeamsMember {
    fn read(member: &Value) -> Self {
        Self {
            aad_object_id: text_field(member, "aadObjectId")
                .or_else(|| text_field(member, "objectId")),
            email: text_field(member, "email").or_else(|| text_field(member, "userPrincipalName")),
            name: text_field(member, "name"),
        }
    }
}

/// The text of a Teams message body, which is HTML: every tag and comment taken out, and an
/// unclosed one to the end (`removeHtmlMarkup`). A typed `<` stays the `&lt;` it was sent as.
pub(super) fn text_of_html(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        text.push_str(&rest[..open]);
        let markup = &rest[open..];
        let end = if markup.starts_with("<!--") {
            markup.find("-->").map(|end| end + 3)
        } else {
            let mut quote = None;
            let mut is_value_next = false;
            markup.char_indices().find_map(|(index, c)| {
                match quote {
                    Some(open) if c == open => quote = None,
                    Some(_) => {}
                    None if c == '>' => return Some(index + 1),
                    None if is_value_next && matches!(c, '"' | '\'') => {
                        quote = Some(c);
                        is_value_next = false;
                    }
                    None if c == '=' => is_value_next = true,
                    None if !c.is_whitespace() => is_value_next = false,
                    None => {}
                }
                None
            })
        };
        rest = end.map_or("", |end| &markup[end..]);
    }
    text.push_str(rest);
    text.trim().to_owned()
}

/// What people and apps wrote on one page of a channel's messages, since `oldest`.
pub(super) fn teams_channel_messages(
    page: &Value,
    oldest: Option<DateTime<Utc>>,
) -> Vec<ChannelMessage> {
    let mut messages = Vec::new();
    for message in page
        .get("value")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let at = |pointer: &str| -> Option<String> {
            message
                .pointer(pointer)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let text = text_of_html(&at("/body/content").unwrap_or_default());
        // "systemEventMessage": someone joined, a tab was added.
        if at("/messageType").as_deref() != Some("message") || text.is_empty() {
            continue;
        }
        let timestamp = at("/createdDateTime")
            .and_then(|at| DateTime::parse_from_rfc3339(&at).ok())
            .map_or_else(Utc::now, |at| at.with_timezone(&Utc));
        if oldest.is_some_and(|oldest| timestamp < oldest) {
            continue;
        }
        messages.push(ChannelMessage {
            text,
            user_id: at("/from/user/id"),
            username: at("/from/user/displayName"),
            timestamp,
        });
    }
    messages
}

/// Microsoft Teams Bot Framework, Graph token exchange, and Incoming Webhook client.
#[derive(Debug, Clone)]
pub struct MicrosoftTeamsClient {
    /// Configured sovereign cloud.
    pub cloud: MicrosoftTeamsCloud,
    /// The value of `MICROSOFT_TEAMS_CLOUD` when it names no cloud: what is asked of Microsoft is
    /// refused with it ([`Self::check_cloud`]).
    pub unknown_cloud: Option<String>,
    /// Optional Entra ID sign-in origin override for local mock tests.
    pub sign_in_origin_override: Option<String>,
    /// Optional Microsoft Graph origin override for local mock tests: where the
    /// Graph calls that read it ([`Self::graph_origin`]) go. A token is still
    /// asked for the cloud's own Graph.
    pub graph_origin_override: Option<String>,
    /// When `true` (default in production), enforces strict `serviceUrl` & webhook host allowlists.
    pub enforce_microsoft_hosts: bool,
    /// How many times a request is sent again that Microsoft could not take
    /// ([`WayOut::ChatRequest`]).
    pub retry_max_attempts: usize,
    /// Base delay for exponential backoff when no `Retry-After` header is present.
    pub retry_base_delay: Duration,
    /// Upper bound on any single retry delay.
    pub retry_max_delay: Duration,
    pub(super) client: Client,
    pub(super) token_cache: Arc<Mutex<HashMap<String, CachedToken>>>,
    pub(super) token_refresh_locks: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl MicrosoftTeamsClient {
    /// Creates a client for `cloud`. Pass `enforce_microsoft_hosts = true` in production.
    pub fn new(cloud: MicrosoftTeamsCloud, enforce_microsoft_hosts: bool) -> Self {
        let client = trusting_process_roots(Client::builder())
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        let tries = WayOut::ChatRequest.tries();
        Self {
            cloud,
            unknown_cloud: None,
            sign_in_origin_override: None,
            graph_origin_override: None,
            enforce_microsoft_hosts,
            retry_max_attempts: tries.most as usize - 1,
            retry_base_delay: tries.first_wait,
            retry_max_delay: tries.longest_wait,
            client,
            token_cache: Arc::new(Mutex::new(HashMap::new())),
            token_refresh_locks: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// The server's client, in the cloud that `setting`, the value of `MICROSOFT_TEAMS_CLOUD`,
    /// names. With one that names none Microsoft Teams is off: whatever is asked of Microsoft
    /// fails with the sentence that names the setting and its values. Only a post to an incoming
    /// webhook still goes out, for its address says where to.
    pub fn of_setting(setting: Option<&str>) -> Self {
        let (cloud, unknown_cloud) = MicrosoftTeamsCloud::of_setting(setting);
        Self {
            unknown_cloud,
            ..Self::new(cloud, true)
        }
    }

    /// Refuses while `MICROSOFT_TEAMS_CLOUD` names no cloud.
    pub fn check_cloud(&self) -> Result<(), TeamsError> {
        match &self.unknown_cloud {
            Some(value) => Err(TeamsError::InvalidCloud(value.clone())),
            None => Ok(()),
        }
    }

    /// The answer to a `request` to Microsoft that goes out this `way`, sent again while `whom`
    /// cannot take it. Every request but a sign-in and an incoming webhook goes through here.
    pub(crate) async fn ask(
        &self,
        way: WayOut,
        whom: &str,
        request: impl Fn() -> RequestBuilder,
    ) -> Result<Response, TeamsError> {
        let no_answer = |error| not_reached(whom, error);
        self.ask_or_say(way, request, no_answer).await
    }

    /// The same, with `no_answer` to say why there is none.
    async fn ask_or_say(
        &self,
        way: WayOut,
        request: impl Fn() -> RequestBuilder,
        no_answer: impl FnOnce(reqwest::Error) -> String,
    ) -> Result<Response, TeamsError> {
        self.check_cloud()?;
        let answer = self.tries(way).response(request).await;
        answer.map_err(|error| TeamsError::Transport(no_answer(error)))
    }

    /// When a request that goes out this `way` is sent again.
    fn tries(&self, way: WayOut) -> Tries {
        Tries {
            most: u32::try_from(self.retry_max_attempts)
                .unwrap_or(u32::MAX)
                .saturating_add(1),
            first_wait: self.retry_base_delay,
            longest_wait: self.retry_max_delay,
            ..way.tries()
        }
    }

    /// The Microsoft Graph origin calls go to: the cloud's, unless a test
    /// overrides it.
    pub fn graph_origin(&self) -> &str {
        self.graph_origin_override
            .as_deref()
            .unwrap_or(self.cloud.hosts().graph_origin)
            .trim_end_matches('/')
    }

    /// The Entra ID sign-in origin token requests go to: the cloud's, unless
    /// a test overrides it.
    pub fn sign_in_origin(&self) -> &str {
        self.sign_in_origin_override
            .as_deref()
            .unwrap_or(self.cloud.hosts().sign_in_origin)
            .trim_end_matches('/')
    }

    /// Where a proactive send or a roster read goes for a team: the stored
    /// `serviceUrl` (any URL when host enforcement is off, for local mocks),
    /// else the cloud's default. With enforcement on, a stored URL that is not
    /// a Teams host is refused; while no cloud is named, every one is.
    pub fn service_url_of(&self, stored_url: Option<&str>) -> Result<String, TeamsError> {
        self.resolve_service_url(stored_url)
    }

    pub(super) fn cached_valid_token(&self, cache_key: &str) -> Option<String> {
        let now = Instant::now();
        let cutoff = now + Duration::from_secs(TOKEN_REFRESH_BUFFER_SECS);
        let mut guard = self.token_cache.lock();
        if let Some(entry) = guard.get(cache_key) {
            if entry.expires_at > cutoff {
                return Some(entry.access_token.clone());
            }
            guard.remove(cache_key);
        }
        None
    }

    pub(super) fn single_flight_lock(&self, cache_key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.token_refresh_locks.lock();
        if !locks.contains_key(cache_key) && locks.len() >= MAX_REFRESH_LOCK_ENTRIES {
            let tokens = self.token_cache.lock();
            prune_refresh_locks_map(&mut locks, &tokens);
        }
        Arc::clone(
            locks
                .entry(cache_key.to_owned())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    pub(super) fn store_cached_token(
        &self,
        cache_key: String,
        access_token: String,
        expires_at: Instant,
    ) {
        let now = Instant::now();
        let cache_len = {
            let mut cache = self.token_cache.lock();
            prune_token_cache_map(&mut cache, now);
            cache.insert(
                cache_key,
                CachedToken {
                    access_token,
                    expires_at,
                },
            );
            cache.len()
        };
        // Strict lock order: always `token_refresh_locks` before `token_cache`.
        let mut locks = self.token_refresh_locks.lock();
        if locks.len() > cache_len && locks.len() >= MAX_REFRESH_LOCK_ENTRIES / 2 {
            let cache = self.token_cache.lock();
            prune_refresh_locks_map(&mut locks, &cache);
        }
    }

    /// A token for `scope` with these credentials: one kept from an earlier
    /// request while it is valid, else asked of Entra ID. With `tells_sign_in`,
    /// how a request that was made went is told to OneUptime Health
    /// (`WorkspaceAppOutcomes.microsoftTeamsSignedIn` and `SignInFailed`,
    /// #12944): a token Entra gave, or what it refused it with. A token kept
    /// from an earlier request says nothing, and is not told.
    pub(super) async fn exchange_oauth_token(
        &self,
        tenant_id: &str,
        client_id: &str,
        client_secret: &str,
        scope: &str,
        tells_sign_in: bool,
    ) -> Result<String, TeamsError> {
        self.check_cloud()?;
        let tell = |outcome: MicrosoftTeamsSignInOutcome| {
            if tells_sign_in {
                let _ = workspace_app_outcomes::microsoft_teams_sign_in(outcome);
            }
        };
        let cache_key = format!("{tenant_id}:{client_id}:{scope}");
        if let Some(token) = self.cached_valid_token(&cache_key) {
            return Ok(token);
        }

        // Single-flight refresh lock per (tenant, client, scope): concurrent
        // callers wait for the in-flight refresh instead of issuing duplicate
        // token requests to Entra ID.
        let lock = self.single_flight_lock(&cache_key);
        let _refresh_guard = lock.lock().await;
        if let Some(token) = self.cached_valid_token(&cache_key) {
            return Ok(token);
        }

        let origin = self
            .sign_in_origin_override
            .as_deref()
            .unwrap_or(self.cloud.hosts().sign_in_origin);
        // The tenant is one path segment, escaped as Node's `encodeURIComponent`
        // escapes it, so no tenant value can point the request elsewhere.
        let url = format!(
            "{}/{}/oauth2/v2.0/token",
            origin.trim_end_matches('/'),
            utf8_percent_encode(tenant_id.trim(), URI_COMPONENT)
        );
        let form = [
            ("grant_type", "client_credentials"),
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("scope", scope),
        ];
        let resp = self
            .tries(WayOut::ChatRequest)
            .response(|| self.client.post(&url).form(&form))
            .await
            .map_err(|err| {
                let why = not_reached("Microsoft Entra ID", err);
                tell(MicrosoftTeamsSignInOutcome::NotSignedIn(
                    entra_not_answered(&why),
                ));
                TeamsError::SignInNotReached(why)
            })?;
        let status = resp.status();
        if !status.is_success() {
            // A refusal is its status and Entra ID's reason, when the body
            // carries one (a proxy's HTML error page does not).
            let text = resp.text().await.unwrap_or_default();
            tell(MicrosoftTeamsSignInOutcome::NotSignedIn(
                read_entra_token_answer(status.as_u16(), status.canonical_reason(), &text),
            ));
            let body: Value = serde_json::from_str(&text).unwrap_or_default();
            let why = format!(
                "HTTP {}: {}",
                status.as_u16(),
                body.get("error_description")
                    .or_else(|| body.get("error"))
                    .and_then(Value::as_str)
                    .unwrap_or("token request rejected")
            );
            return Err(if Failure::of_status(status.as_u16()).is_some() {
                TeamsError::SignInNotAnswered(why)
            } else {
                TeamsError::TokenExchange(why)
            });
        }
        let body: Value = match resp.json().await {
            Ok(body) => body,
            Err(e) => {
                tell(MicrosoftTeamsSignInOutcome::NotSignedIn(
                    entra_not_answered("Microsoft Entra ID answered without a token."),
                ));
                return Err(TeamsError::SignInNotAnswered(format!(
                    "invalid token JSON: {e}"
                )));
            }
        };
        let Some(token) = body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            tell(MicrosoftTeamsSignInOutcome::NotSignedIn(
                entra_not_answered("Microsoft Entra ID answered without a token."),
            ));
            return Err(TeamsError::SignInNotAnswered(
                "missing access_token".to_owned(),
            ));
        };
        tell(MicrosoftTeamsSignInOutcome::SignedIn);
        let expires_in = body
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(3_600);
        self.store_cached_token(
            cache_key,
            token.clone(),
            Instant::now() + Duration::from_secs(expires_in),
        );
        Ok(token)
    }

    /// The token `app`'s bot writes with, whichever organization it writes to: asked of Entra ID
    /// again five minutes before it runs out.
    ///
    /// The bot signs in where its app is registered, not at the tenant of who reads the message:
    /// Microsoft gives a single-tenant bot its token there alone
    /// (<https://learn.microsoft.com/azure/bot-service/rest-api/bot-framework-rest-connector-authentication>).
    pub async fn get_bot_access_token(
        &self,
        app: &TeamsAppCredentials,
    ) -> Result<String, TeamsError> {
        self.check_cloud()?;
        let (client_id, client_secret) = app.client().ok_or(TeamsError::NoApp)?;
        self.exchange_oauth_token(
            app.bot_tenant(),
            client_id,
            client_secret,
            self.cloud.hosts().bot_oauth_scope,
            true,
        )
        .await
    }

    /// Exchanges a per-project Microsoft Graph access token (`<= 300s` expiry refresh buffer).
    pub async fn get_graph_access_token(
        &self,
        tenant_id: &str,
        client_id: &str,
        client_secret: &str,
    ) -> Result<String, TeamsError> {
        let scope = format!("{}/.default", self.cloud.hosts().graph_origin);
        self.exchange_oauth_token(tenant_id, client_id, client_secret, &scope, false)
            .await
    }

    /// Posts an Adaptive Card built elsewhere as the bot's message in a channel or a chat, with
    /// `summary` as what its notification says (`sendAdaptiveCardToChannel`): its activity.
    /// `service_url` is one [`Self::service_url_of`] resolved.
    pub async fn send_card(
        &self,
        service_url: &str,
        conversation_id: &str,
        bot_token: &str,
        card: &Value,
        summary: Option<&str>,
    ) -> Result<String, TeamsError> {
        self.post_activity_once(service_url, conversation_id, bot_token, card, summary)
            .await
    }

    /// Fetches team details (`aadGroupId` and `name`) from the Bot Connector
    /// (`GET {serviceUrl}/v3/teams/{encodeURIComponent(teamId)}`, Node's
    /// `BotFrameworkRouting.getTeamDetails`).
    pub async fn fetch_team_details(
        &self,
        service_url: Option<&str>,
        team_id: &str,
        bot_token: &str,
    ) -> Result<TeamsTeamDetails, TeamsError> {
        if team_id.trim().is_empty() {
            return Ok(TeamsTeamDetails::default());
        }
        let url = format!(
            "{}/v3/teams/{}",
            self.resolve_service_url(service_url)?.trim_end_matches('/'),
            encode_uri_segment(team_id)
        );
        let team = self.get_from_bot_connector(&url, bot_token).await?;
        Ok(TeamsTeamDetails {
            aad_group_id: text_field(&team, "aadGroupId"),
            name: text_field(&team, "name"),
        })
    }

    /// Who somebody is in a conversation the bot is in, by their id there ("29:…"): what
    /// connects them to a OneUptime account (`TeamsInfo.getMember`). A team's members are asked
    /// for by the team's own id. `service_url` is one [`Self::service_url_of`] resolved.
    pub async fn conversation_member(
        &self,
        service_url: &str,
        conversation_id: &str,
        member_id: &str,
        bot_token: &str,
    ) -> Result<TeamsMember, TeamsError> {
        let url = format!(
            "{}/v3/conversations/{}/members/{}",
            service_url.trim_end_matches('/'),
            encode_uri_segment(conversation_id),
            encode_uri_segment(member_id)
        );
        let member = self.get_from_bot_connector(&url, bot_token).await?;
        Ok(TeamsMember::read(&member))
    }

    /// Everybody in a conversation the bot is in, the bot too, each with their id there
    /// (`TeamsInfo.getPagedMembers`). `service_url` is one [`Self::service_url_of`] resolved.
    pub async fn conversation_members(
        &self,
        service_url: &str,
        conversation_id: &str,
        bot_token: &str,
    ) -> Result<Vec<(String, TeamsMember)>, TeamsError> {
        let first_page = format!(
            "{}/v3/conversations/{}/pagedmembers?pageSize=500",
            service_url.trim_end_matches('/'),
            encode_uri_segment(conversation_id)
        );
        let mut url = first_page.clone();
        let mut members = Vec::new();
        for _ in 0..MOST_PAGES_OF_MEMBERS {
            let page = self.get_from_bot_connector(&url, bot_token).await?;
            let of_page = page.get("members").and_then(Value::as_array);
            members.extend(of_page.into_iter().flatten().map(|member| {
                let id = text_field(member, "id").unwrap_or_default();
                (id, TeamsMember::read(member))
            }));
            let Some(next) = text_field(&page, "continuationToken") else {
                break;
            };
            url = format!(
                "{first_page}&continuationToken={}",
                encode_uri_segment(&next)
            );
        }
        Ok(members)
    }

    async fn get_from_bot_connector(
        &self,
        url: &str,
        bot_token: &str,
    ) -> Result<Value, TeamsError> {
        let response = self
            .ask(WayOut::ChatRequest, "Microsoft Teams", || {
                self.client.get(url).bearer_auth(bot_token)
            })
            .await?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let answer: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(answer);
        }
        let code = answer
            .pointer("/error/code")
            .or_else(|| answer.get("code"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code,
            message: text,
        })
    }

    /// Deletes an activity the bot posted. One that is not there any more - somebody deleted
    /// it - is deleted.
    pub async fn delete_activity(
        &self,
        service_url: &str,
        conversation_id: &str,
        activity_id: &str,
        bot_token: &str,
    ) -> Result<(), TeamsError> {
        let url = format!(
            "{}/v3/conversations/{}/activities/{}",
            service_url.trim_end_matches('/'),
            encode_uri_segment(conversation_id),
            encode_uri_segment(activity_id)
        );
        let response = self
            .ask(WayOut::ChatRequest, "Microsoft Teams", || {
                self.client.delete(&url).bearer_auth(bot_token)
            })
            .await?;
        let status = response.status();
        if status.is_success() || status == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        let message = response.text().await.unwrap_or_default();
        let answer: Value = serde_json::from_str(&message).unwrap_or(Value::Null);
        let code = answer
            .pointer("/error/code")
            .or_else(|| answer.get("code"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        if matches!(
            code.as_deref(),
            Some("NotFound" | "ActivityNotFoundInConversation")
        ) {
            return Ok(());
        }
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code,
            message,
        })
    }

    /// Sends an arbitrary Bot Framework activity (`MicrosoftTeamsAiAnswer.toActivity`, typing
    /// indicator, or text reply) to `conversation_id`, returning its activity ID.
    pub async fn send_activity(
        &self,
        service_url: &str,
        conversation_id: &str,
        bot_token: &str,
        activity: &Value,
    ) -> Result<String, TeamsError> {
        self.post_activity(service_url, conversation_id, bot_token, activity)
            .await
    }

    /// Sends a Bot Framework `{ "type": "typing" }` activity in a personal or group chat while
    /// OneUptime AI writes an answer (`MicrosoftTeams.sendAnswerPlaceholder`).
    pub async fn send_typing(
        &self,
        service_url: &str,
        conversation_id: &str,
        bot_token: &str,
    ) -> Result<(), TeamsError> {
        let activity = json!({ "type": "typing" });
        let _ = self
            .post_activity(service_url, conversation_id, bot_token, &activity)
            .await?;
        Ok(())
    }

    /// Replaces an existing Bot Framework activity in place (`PUT .../activities/{activity_id}`)
    /// with an arbitrary activity payload (such as an AI-labeled answer replacing `"Looking into it…"`).
    pub async fn update_activity(
        &self,
        service_url: &str,
        conversation_id: &str,
        activity_id: &str,
        bot_token: &str,
        activity: &Value,
    ) -> Result<(), TeamsError> {
        let mut payload = activity.clone();
        if let Some(map) = payload.as_object_mut() {
            map.insert("id".to_owned(), json!(activity_id));
        }
        let response = self
            .ask(WayOut::ChatRequest, "Microsoft Teams", || {
                self.client
                    .put(format!(
                        "{}/v3/conversations/{}/activities/{}",
                        service_url.trim_end_matches('/'),
                        encode_uri_segment(conversation_id),
                        encode_uri_segment(activity_id)
                    ))
                    .bearer_auth(bot_token)
                    .json(&payload)
            })
            .await?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let message = response.text().await.unwrap_or_default();
        let answer: Value = serde_json::from_str(&message).unwrap_or(Value::Null);
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: answer
                .pointer("/error/code")
                .or_else(|| answer.get("code"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            message,
        })
    }

    /// Says something in a channel's thread or a chat as the bot, in Markdown
    /// (`sendTextReplyToChannelThread`): its activity. A thread's `conversation_id` is
    /// `<channel>;messageid=<its first message>`.
    pub async fn send_text(
        &self,
        service_url: &str,
        conversation_id: &str,
        bot_token: &str,
        markdown: &str,
    ) -> Result<String, TeamsError> {
        let activity = json!({
            "type": "message",
            "text": markdown,
            "textFormat": "markdown"
        });
        self.post_activity(service_url, conversation_id, bot_token, &activity)
            .await
    }

    pub(super) async fn post_activity_once(
        &self,
        service_url: &str,
        conversation_id: &str,
        bot_token: &str,
        card: &Value,
        summary: Option<&str>,
    ) -> Result<String, TeamsError> {
        let mut activity = json!({
            "type": "message",
            "attachments": [{
                "contentType": "application/vnd.microsoft.card.adaptive",
                "content": card
            }]
        });
        if let Some(summary) = summary.filter(|summary| !summary.trim().is_empty()) {
            activity["summary"] = json!(summary);
        }
        self.post_activity(service_url, conversation_id, bot_token, &activity)
            .await
    }

    /// Posts an activity as the bot, asked again while Microsoft Teams is busy.
    pub(super) async fn post_activity(
        &self,
        service_url: &str,
        conversation_id: &str,
        bot_token: &str,
        activity: &Value,
    ) -> Result<String, TeamsError> {
        let url = format!(
            "{}/v3/conversations/{}/activities",
            service_url.trim_end_matches('/'),
            encode_uri_segment(conversation_id)
        );
        let request = || {
            let request = self.client.post(&url).bearer_auth(bot_token);
            request.json(activity)
        };
        let no_answer = |error| message_not_reached("Microsoft Teams", error);
        let resp = self
            .ask_or_say(WayOut::ChatPost, request, no_answer)
            .await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(parsed
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned());
        }
        let err_code = parsed
            .pointer("/error/code")
            .or_else(|| parsed.get("code"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: err_code,
            message: text,
        })
    }

    /// Where a proactive send goes: the stored `serviceUrl` (any URL when host
    /// enforcement is off, for local mocks), else the cloud's default. With
    /// enforcement on, a stored URL that is not a Teams host is refused.
    pub(super) fn resolve_service_url(
        &self,
        stored_url: Option<&str>,
    ) -> Result<String, TeamsError> {
        self.check_cloud()?;
        match stored_url.map(str::trim).filter(|s| !s.is_empty()) {
            Some(url) if !self.enforce_microsoft_hosts => Ok(url.to_owned()),
            stored => MicrosoftTeamsServiceUrl::resolve(stored, self.cloud),
        }
    }

    /// Posts `card` (built at `budget`). When Teams refuses a card that shows
    /// images in a way the images can have caused (HTTP 400 / 413), the same
    /// card with each image as its alt text is posted at the same budget, and
    /// every later rung leaves the images out. `card` ends as the last card posted.
    pub(super) async fn post_card_at_budget(
        &self,
        send: &ProactiveCard<'_>,
        budget: usize,
        include_images: &mut bool,
        card: &mut Value,
    ) -> Result<TeamsActivityResult, TeamsError> {
        match self.post_card(send, card).await {
            Ok(activity_id) => Ok(TeamsActivityResult {
                activity_id,
                budget_used: budget,
                stripped_images: !*include_images,
            }),
            Err(err) if card_has_image(card) && err.may_be_refused_for_images() => {
                *include_images = false;
                *card = send.card(budget, false);
                let activity_id = self.post_card(send, card).await?;
                Ok(TeamsActivityResult {
                    activity_id,
                    budget_used: budget,
                    stripped_images: true,
                })
            }
            Err(err) => Err(err),
        }
    }

    pub(super) async fn post_card(
        &self,
        send: &ProactiveCard<'_>,
        card: &Value,
    ) -> Result<String, TeamsError> {
        self.post_activity_once(
            &send.service_url,
            send.conversation_id,
            send.bot_token,
            card,
            None,
        )
        .await
    }

    /// Sends a proactive Adaptive Card v1.5 activity stepping down the exact
    /// `[40 KiB, 20 KiB, 0]` UTF-16 budget retry ladder on HTTP `413` /
    /// `MessageSizeTooBig`, and stripping inline images if Teams rejects them.
    /// Only a "too large" refusal moves on to the next rung; a rung whose card
    /// is the one just refused is skipped, and the last refusal is the error
    /// (Node `MicrosoftTeamsReplies.sendCardWithinSizeLimit`).
    pub async fn send_proactive_card(
        &self,
        service_url: Option<&str>,
        conversation_id: &str,
        bot_token: &str,
        title: &str,
        markdown: &str,
        buttons: &[TeamsCardButton],
    ) -> Result<TeamsActivityResult, TeamsError> {
        self.send_proactive_card_mentioning(
            service_url,
            conversation_id,
            bot_token,
            (title, markdown),
            buttons,
            &[],
        )
        .await
    }

    /// [`Self::send_proactive_card`] of a `(title, Markdown)` that mentions people: Teams
    /// notifies each of `mentions` the Markdown writes.
    pub async fn send_proactive_card_mentioning(
        &self,
        service_url: Option<&str>,
        conversation_id: &str,
        bot_token: &str,
        (title, markdown): (&str, &str),
        buttons: &[TeamsCardButton],
        mentions: &[WorkspaceMention],
    ) -> Result<TeamsActivityResult, TeamsError> {
        let send = ProactiveCard {
            service_url: self.resolve_service_url(service_url)?,
            conversation_id,
            bot_token,
            title,
            markdown,
            buttons,
            mentions,
        };
        let [first_budget, smaller_budgets @ ..] = MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES;
        let mut include_images = true;
        let mut card = send.card(first_budget, include_images);
        let mut result = self
            .post_card_at_budget(&send, first_budget, &mut include_images, &mut card)
            .await;
        for budget in smaller_budgets {
            if !result.as_ref().is_err_and(TeamsError::is_message_too_large) {
                break;
            }
            let smaller = send.card(budget, include_images);
            if smaller == card {
                continue;
            }
            card = smaller;
            result = self
                .post_card_at_budget(&send, budget, &mut include_images, &mut card)
                .await;
        }
        result
    }

    /// Opens (or retrieves) the chat of `app`'s bot with `user_id`, a person of the organization
    /// `tenant_id` (`POST {serviceUrl}/v3/conversations`, `#14450` Finding 3).
    pub async fn create_personal_conversation(
        &self,
        service_url: Option<&str>,
        app: &TeamsAppCredentials,
        bot_token: &str,
        user_id: &str,
        tenant_id: &str,
    ) -> Result<String, TeamsError> {
        let (client_id, _) = app.client().ok_or(TeamsError::NoApp)?;
        let resolved = self.resolve_service_url(service_url)?;
        let url = format!("{}/v3/conversations", resolved.trim_end_matches('/'));
        let body = json!({
            // What Teams calls a bot's account.
            "bot": { "id": format!("28:{client_id}") },
            "members": [{ "id": user_id }],
            "channelData": {
                "tenant": { "id": tenant_id }
            },
            "isGroup": false,
        });
        let resp = self
            .ask(WayOut::ChatRequest, "Microsoft Teams", || {
                self.client.post(&url).bearer_auth(bot_token).json(&body)
            })
            .await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            let conv_id = parsed
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    TeamsError::Transport(
                        "Microsoft Teams did not name the chat it opened.".to_owned(),
                    )
                })?;
            return Ok(conv_id.to_owned());
        }
        let err_code = parsed
            .pointer("/error/code")
            .or_else(|| parsed.get("code"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: err_code,
            message: text,
        })
    }

    /// Draws a card again as `card`, built elsewhere, with `summary` as what its notification says
    /// (`MicrosoftTeamsUtil.updateMessage`). `service_url` is one [`Self::service_url_of`]
    /// resolved.
    pub async fn update_card(
        &self,
        service_url: &str,
        conversation_id: &str,
        activity_id: &str,
        bot_token: &str,
        card: &Value,
        summary: Option<&str>,
    ) -> Result<(), TeamsError> {
        let mut activity = json!({
            "type": "message",
            "id": activity_id,
            "attachments": [{
                "contentType": "application/vnd.microsoft.card.adaptive",
                "content": card
            }]
        });
        if let Some(summary) = summary.filter(|summary| !summary.trim().is_empty()) {
            activity["summary"] = json!(summary);
        }
        let response = self
            .ask(WayOut::ChatRequest, "Microsoft Teams", || {
                self.client
                    .put(format!(
                        "{}/v3/conversations/{}/activities/{}",
                        service_url.trim_end_matches('/'),
                        encode_uri_segment(conversation_id),
                        encode_uri_segment(activity_id)
                    ))
                    .bearer_auth(bot_token)
                    .json(&activity)
            })
            .await?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let message = response.text().await.unwrap_or_default();
        let answer: Value = serde_json::from_str(&message).unwrap_or(Value::Null);
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: answer
                .pointer("/error/code")
                .or_else(|| answer.get("code"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            message,
        })
    }

    /// Updates an existing Bot Framework Adaptive Card activity in place
    /// (`PUT {serviceUrl}/v3/conversations/{conversationId}/activities/{activityId}`).
    #[allow(clippy::too_many_arguments)]
    pub async fn update_proactive_card(
        &self,
        service_url: Option<&str>,
        conversation_id: &str,
        activity_id: &str,
        bot_token: &str,
        title: &str,
        markdown: &str,
        buttons: &[TeamsCardButton],
    ) -> Result<String, TeamsError> {
        let resolved = self.resolve_service_url(service_url)?;
        let card = build_adaptive_card_v15(
            title,
            markdown,
            buttons,
            MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES[0],
            true,
        );
        self.update_card(
            &resolved,
            conversation_id,
            activity_id,
            bot_token,
            &card,
            None,
        )
        .await?;
        Ok(activity_id.to_owned())
    }

    /// Creates a standard channel in a Microsoft Teams team via Microsoft Graph.
    pub async fn create_team_channel(
        &self,
        graph_token: &str,
        team_id: &str,
        display_name: &str,
        description: Option<&str>,
    ) -> Result<(String, String), TeamsError> {
        let graph = self.graph_origin();
        let url = format!(
            "{graph}/v1.0/teams/{}/channels",
            encode_uri_segment(team_id)
        );
        let body = json!({
            "displayName": display_name,
            "description": description.unwrap_or(""),
            "membershipType": "standard",
        });
        let resp = self
            .ask(WayOut::ChatPost, "Microsoft Graph", || {
                self.client.post(&url).bearer_auth(graph_token).json(&body)
            })
            .await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            let id = parsed
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let name = parsed
                .get("displayName")
                .and_then(Value::as_str)
                .unwrap_or(display_name)
                .to_owned();
            return Ok((id, name));
        }
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: parsed
                .pointer("/error/code")
                .and_then(Value::as_str)
                .map(str::to_owned),
            message: text,
        })
    }

    /// Lists channels in a Microsoft Teams team via Microsoft Graph.
    pub async fn list_team_channels(
        &self,
        graph_token: &str,
        team_id: &str,
    ) -> Result<Vec<(String, String)>, TeamsError> {
        let graph = self.graph_origin();
        let url = format!(
            "{graph}/v1.0/teams/{}/channels",
            encode_uri_segment(team_id)
        );
        let resp = self
            .ask(WayOut::ChatRequest, "Microsoft Graph", || {
                self.client.get(&url).bearer_auth(graph_token)
            })
            .await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            let items = parsed
                .get("value")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let id = item.get("id")?.as_str()?.to_owned();
                            let name = item.get("displayName")?.as_str()?.to_owned();
                            Some((id, name))
                        })
                        .collect()
                })
                .unwrap_or_default();
            return Ok(items);
        }
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: parsed
                .pointer("/error/code")
                .and_then(Value::as_str)
                .map(str::to_owned),
            message: text,
        })
    }

    /// Reads the display topic of a Microsoft Teams chat via Microsoft Graph
    /// (`GET /v1.0/chats/{chatId}?$select=id,topic,chatType`).
    /// Returns `Ok(Some(topic))` when named, `Ok(None)` when unnamed, or
    /// `Err(TeamsError::Api { status_code: 401 | 403, .. })` when permission is denied.
    pub async fn get_chat_topic(
        &self,
        graph_token: &str,
        chat_id: &str,
    ) -> Result<Option<String>, TeamsError> {
        let graph = self.graph_origin();
        let url = format!(
            "{graph}/v1.0/chats/{}?$select=id,topic,chatType",
            encode_uri_segment(chat_id)
        );
        let parsed = self.graph_get(graph_token, &url).await?;
        Ok(parsed
            .get("topic")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned))
    }

    /// Lists Microsoft Teams teams in the connected tenant via Microsoft Graph
    /// (`GET /v1.0/groups?$filter=resourceProvisioningOptions/Any(x:x eq 'Team')&$select=id,displayName`).
    pub async fn list_teams(&self, graph_token: &str) -> Result<Vec<(String, String)>, TeamsError> {
        let graph = self.graph_origin();
        let mut url = format!(
            "{graph}/v1.0/groups?$filter=resourceProvisioningOptions/Any(x:x%20eq%20'Team')&$select=id,displayName"
        );
        let mut teams: Vec<(String, String)> = Vec::new();
        for _ in 0..50 {
            let page = self.graph_get(graph_token, &url).await?;
            if let Some(arr) = page.get("value").and_then(Value::as_array) {
                for item in arr {
                    if let Some(id) = item
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let name = item
                            .get("displayName")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(id);
                        teams.push((id.to_owned(), name.to_owned()));
                    }
                }
            }
            let next = page.get("@odata.nextLink").and_then(Value::as_str);
            match next {
                Some(next_url) if !next_url.trim().is_empty() => {
                    if self.enforce_microsoft_hosts {
                        let validated = validate_graph_next_link(next_url, self.cloud)?;
                        url = validated.to_string();
                    } else {
                        url = next_url.to_owned();
                    }
                }
                _ => break,
            }
        }
        Ok(teams)
    }

    /// What was said in a channel since `oldest`, oldest first: its latest `limit` messages at
    /// most (`MicrosoftTeamsUtil.getChannelMessages`). A page that fails keeps what was read
    /// before it.
    pub async fn channel_messages(
        &self,
        graph_token: &str,
        team_id: &str,
        channel_id: &str,
        limit: usize,
        oldest: Option<DateTime<Utc>>,
    ) -> Result<Vec<ChannelMessage>, TeamsError> {
        let mut url = format!(
            "{}/v1.0/teams/{}/channels/{}/messages?$top={}",
            self.graph_origin(),
            encode_uri_segment(team_id),
            encode_uri_segment(channel_id),
            limit.clamp(1, 50)
        );
        let mut messages: Vec<ChannelMessage> = Vec::new();
        for _ in 0..MAX_CHANNEL_HISTORY_PAGES {
            let page = match self.graph_get(graph_token, &url).await {
                Ok(page) => page,
                Err(_) if !messages.is_empty() => break,
                Err(error) => return Err(error),
            };
            messages.extend(teams_channel_messages(&page, oldest));
            let next = page.get("@odata.nextLink").and_then(Value::as_str);
            match next.map(|next| validate_graph_next_link(next, self.cloud)) {
                Some(Ok(next)) if messages.len() < limit => url = next.to_string(),
                _ => break,
            }
        }
        messages.sort_by_key(|message| message.timestamp);
        let surplus = messages.len().saturating_sub(limit);
        Ok(messages.split_off(surplus))
    }

    pub(super) async fn graph_get(
        &self,
        graph_token: &str,
        url: &str,
    ) -> Result<Value, TeamsError> {
        let response = self
            .ask(WayOut::ChatRequest, "Microsoft Graph", || {
                self.client.get(url).bearer_auth(graph_token)
            })
            .await?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(parsed);
        }
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: parsed
                .pointer("/error/code")
                .and_then(Value::as_str)
                .map(str::to_owned),
            message: text,
        })
    }

    /// Fetches recent raw chat messages for a 1:1 / personal Teams chat via Microsoft Graph
    /// (`GET /v1.0/chats/{chatId}/messages?$top={limit}`).
    pub async fn chat_messages_raw(
        &self,
        graph_token: &str,
        chat_id: &str,
        limit: usize,
    ) -> Result<Vec<Value>, TeamsError> {
        let encoded_chat = utf8_percent_encode(chat_id.trim(), URI_COMPONENT).to_string();
        let url = format!(
            "{}/v1.0/chats/{encoded_chat}/messages?$top={}",
            self.graph_origin(),
            limit.clamp(1, 50)
        );
        let page = self.graph_get(graph_token, &url).await?;
        Ok(page
            .get("value")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    /// Fetches a Teams channel thread's replies plus its root message via Microsoft Graph
    /// (`MicrosoftTeams.getConversationHistoryTurns`).
    pub async fn channel_thread_messages_raw(
        &self,
        graph_token: &str,
        team_id: &str,
        channel_id: &str,
        root_message_id: &str,
        limit: usize,
    ) -> Result<Vec<Value>, TeamsError> {
        let origin = self.graph_origin();
        let team = encode_uri_segment(team_id);
        let channel = encode_uri_segment(channel_id);
        let root = encode_uri_segment(root_message_id);
        let replies_url = format!(
            "{origin}/v1.0/teams/{team}/channels/{channel}/messages/{root}/replies?$top={}",
            limit.clamp(1, 50)
        );
        let mut raw_messages = match self.graph_get(graph_token, &replies_url).await {
            Ok(page) => page
                .get("value")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let root_url = format!("{origin}/v1.0/teams/{team}/channels/{channel}/messages/{root}");
        if let Ok(root_msg) = self.graph_get(graph_token, &root_url).await {
            raw_messages.push(root_msg);
        }
        Ok(raw_messages)
    }

    /// Archives a Microsoft Teams channel via Microsoft Graph.
    pub async fn archive_team_channel(
        &self,
        graph_token: &str,
        team_id: &str,
        channel_id: &str,
    ) -> Result<(), TeamsError> {
        let graph = self.graph_origin();
        let url = format!(
            "{graph}/v1.0/teams/{}/channels/{}/archive",
            encode_uri_segment(team_id),
            encode_uri_segment(channel_id)
        );
        let resp = self
            .ask(WayOut::ChatRequest, "Microsoft Graph", || {
                self.client
                    .post(&url)
                    .bearer_auth(graph_token)
                    .json(&json!({}))
            })
            .await?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let text = resp.text().await.unwrap_or_default();
        Err(TeamsError::Api {
            status_code: status.as_u16(),
            code: None,
            message: text,
        })
    }

    /// Sends a `MessageCard` (`<= 24 KiB`) to an allowlisted Teams Incoming Webhook URL.
    pub async fn send_incoming_webhook(
        &self,
        webhook_url: &str,
        title: &str,
        markdown: &str,
    ) -> Result<(), TeamsError> {
        if self.enforce_microsoft_hosts && !is_valid_teams_incoming_webhook_url(webhook_url) {
            return Err(TeamsError::UntrustedWebhookUrl(webhook_url.to_owned()));
        }
        let card = build_incoming_webhook_message_card(title, markdown);
        let resp = self
            .tries(WayOut::ChatPost)
            .response(|| self.client.post(webhook_url).json(&card))
            .await
            .map_err(|err| TeamsError::Transport(not_reached("Microsoft Teams", err)))?;
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            return Err(TeamsError::Api {
                status_code: status,
                code: None,
                message: text,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod cache_and_encoding_tests {
    use super::*;
    use axum::extract::Request;
    use axum::routing::any;
    use axum::Router;
    use tokio::net::TcpListener;

    #[test]
    fn token_cache_and_refresh_locks_evict_expired_and_stay_bounded() {
        let client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        let now = Instant::now();

        // Insert expired entries and verify lookup removes them.
        client.token_cache.lock().insert(
            "expired-tenant".to_owned(),
            CachedToken {
                access_token: "stale".to_owned(),
                expires_at: now + Duration::from_secs(10), // within 300s refresh buffer
            },
        );
        assert_eq!(client.cached_valid_token("expired-tenant"), None);
        assert!(
            !client.token_cache.lock().contains_key("expired-tenant"),
            "expired entry should be evicted on lookup"
        );

        // Exceed MAX_TOKEN_CACHE_ENTRIES and MAX_REFRESH_LOCK_ENTRIES.
        for i in 0..(MAX_TOKEN_CACHE_ENTRIES + 50) {
            let key = format!("tenant-{i}:client:scope");
            let _lock = client.single_flight_lock(&key);
            drop(_lock);
            client.store_cached_token(
                key,
                format!("tok-{i}"),
                now + Duration::from_secs(3_600 + i as u64),
            );
        }

        assert!(
            client.token_cache.lock().len() <= MAX_TOKEN_CACHE_ENTRIES,
            "token_cache exceeded cap: {}",
            client.token_cache.lock().len()
        );
        assert!(
            client.token_refresh_locks.lock().len() <= MAX_REFRESH_LOCK_ENTRIES,
            "token_refresh_locks exceeded cap: {}",
            client.token_refresh_locks.lock().len()
        );
        // Earliest entries should have been evicted while newest remain cached.
        assert_eq!(
            client.cached_valid_token(&format!(
                "tenant-{}:client:scope",
                MAX_TOKEN_CACHE_ENTRIES + 49
            )),
            Some(format!("tok-{}", MAX_TOKEN_CACHE_ENTRIES + 49))
        );
    }

    #[tokio::test]
    async fn activity_endpoints_percent_encode_special_conversation_and_activity_ids(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let recorded = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let recorded_clone = Arc::clone(&recorded);
        let app = Router::new().fallback(any(move |req: Request| {
            let recorded = Arc::clone(&recorded_clone);
            async move {
                recorded
                    .lock()
                    .push((req.method().to_string(), req.uri().to_string()));
                axum::Json(json!({ "id": "act-new" }))
            }
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        let conv = "19:a/b;c=d@thread.tacv2";
        let act = "act/1;x=2:y";
        let enc_conv = "19%3Aa%2Fb%3Bc%3Dd%40thread.tacv2";
        let enc_act = "act%2F1%3Bx%3D2%3Ay";

        client
            .send_activity(
                &base,
                conv,
                "bot-tok",
                &json!({ "type": "message", "text": "hi" }),
            )
            .await?;
        client
            .update_activity(
                &base,
                conv,
                act,
                "bot-tok",
                &json!({ "type": "message", "text": "updated" }),
            )
            .await?;
        client
            .update_card(
                &base,
                conv,
                act,
                "bot-tok",
                &json!({ "type": "AdaptiveCard" }),
                None,
            )
            .await?;
        client.delete_activity(&base, conv, act, "bot-tok").await?;

        server.abort();
        let calls = recorded.lock().clone();
        assert_eq!(
            calls,
            vec![
                (
                    "POST".to_owned(),
                    format!("/v3/conversations/{enc_conv}/activities")
                ),
                (
                    "PUT".to_owned(),
                    format!("/v3/conversations/{enc_conv}/activities/{enc_act}")
                ),
                (
                    "PUT".to_owned(),
                    format!("/v3/conversations/{enc_conv}/activities/{enc_act}")
                ),
                (
                    "DELETE".to_owned(),
                    format!("/v3/conversations/{enc_conv}/activities/{enc_act}")
                ),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn teams_client_mentions_delete_not_found_and_graph_error_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // ProactiveCard::card with mentions (matching, duplicate, absent)
        let mentions = [
            WorkspaceMention {
                text: "<at>Alice</at>".to_owned(),
                workspace_user_id: "aad-1".to_owned(),
                name: "Alice".to_owned(),
            },
            WorkspaceMention {
                text: "<at>Alice</at>".to_owned(),
                workspace_user_id: "aad-1".to_owned(),
                name: "Alice".to_owned(),
            },
            WorkspaceMention {
                text: "<at>Bob</at>".to_owned(),
                workspace_user_id: "aad-2".to_owned(),
                name: "Bob".to_owned(),
            },
        ];
        let proactive = ProactiveCard {
            service_url: "https://smba.trafficmanager.net/teams".to_owned(),
            conversation_id: "c1",
            bot_token: "bot-tok",
            title: "Alert",
            markdown: "Hello <at>Alice</at>",
            buttons: &[],
            mentions: &mentions,
        };
        let card = proactive.card(10_000, true);
        assert_eq!(
            card.pointer("/msteams/entities")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1)
        );

        let app = Router::new()
            .route(
                "/v3/teams/{team}",
                any(|| async {
                    (
                        axum::http::StatusCode::FORBIDDEN,
                        axum::Json(
                            json!({ "error": { "code": "Forbidden", "message": "denied" } }),
                        ),
                    )
                }),
            )
            .route(
                "/v1.0/teams/{team}/channels",
                any(|| async {
                    (
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                        axum::Json(json!({ "error": { "code": "InternalError" } })),
                    )
                }),
            )
            .route(
                "/v3/conversations/{conv}/activities/{act}",
                any(|req: Request| async move {
                    if req.uri().path().contains("gone") {
                        (
                            axum::http::StatusCode::NOT_FOUND,
                            axum::Json(
                                json!({ "error": { "code": "ActivityNotFoundInConversation" } }),
                            ),
                        )
                    } else {
                        (
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                            axum::Json(json!({ "code": "ServerErr" })),
                        )
                    }
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        client.graph_origin_override = Some(base.clone());
        client.retry_base_delay = Duration::ZERO;

        // Empty team_id returns default TeamsTeamDetails; non-empty hits 403 error
        assert_eq!(
            client
                .fetch_team_details(Some(&base), "   ", "bot-tok")
                .await?
                .name,
            None
        );
        assert!(client
            .fetch_team_details(Some(&base), "team-1", "bot-tok")
            .await
            .is_err());
        assert!(client.list_team_channels("tok", "team-1").await.is_err());

        // delete_activity: ActivityNotFoundInConversation -> Ok(()), 500 -> Err
        client
            .delete_activity(&base, "c1", "act-gone", "bot-tok")
            .await?;
        assert!(client
            .delete_activity(&base, "c1", "act-fail", "bot-tok")
            .await
            .is_err());

        // Transport errors against closed port
        client.graph_origin_override = Some("http://127.0.0.1:1".to_owned());
        assert!(client
            .fetch_team_details(Some("http://127.0.0.1:1"), "team-1", "bot-tok")
            .await
            .is_err());
        assert!(client.list_team_channels("tok", "team-1").await.is_err());
        assert!(client
            .delete_activity("http://127.0.0.1:1", "c1", "a1", "bot-tok")
            .await
            .is_err());

        srv.abort();
        Ok(())
    }
}
