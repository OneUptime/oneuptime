use super::*;
use ou_config::EnvSource;

pub(super) async fn create_meeting_with_loaded_connection(
    pool: &PgPool,
    endpoints: &VideoCallProviderEndpoints,
    token_store: &UnifiedVideoCallTokenStore,
    connection_id: Uuid,
    project_id: Option<Uuid>,
    conn: &LoadedConnection,
    request: &VideoCallMeetingRequest,
) -> Result<CreatedVideoCall, String> {
    if conn.provider == CUSTOM_LINK_PROVIDER {
        return create_custom_link_meeting(conn);
    }

    let resolved = token_store
        .get_access_token(pool, connection_id, project_id, Utc::now())
        .await
        .map_err(|err| err.to_meeting_string())?;

    create_meeting_with_resolved_token(endpoints, conn, &resolved, request).await
}

fn create_custom_link_meeting(conn: &LoadedConnection) -> Result<CreatedVideoCall, String> {
    let join_url = conn
        .config
        .get("joinUrl")
        .and_then(Value::as_str)
        .unwrap_or_default();
    validate_meeting_link(join_url, "Meeting link")?;
    Ok(CreatedVideoCall {
        provider: CUSTOM_LINK_PROVIDER.to_owned(),
        join_url: ou_model_hooks::js::trim(join_url).to_owned(),
        external_meeting_id: None,
        external_calendar_event_id: None,
        not_recorded: None,
        connection_name: conn.name.clone(),
    })
}

async fn create_meeting_with_resolved_token(
    endpoints: &VideoCallProviderEndpoints,
    conn: &LoadedConnection,
    resolved: &UnifiedVideoCallToken,
    request: &VideoCallMeetingRequest,
) -> Result<CreatedVideoCall, String> {
    let client = http_client()?;

    match conn.provider.as_str() {
        "Zoom" => {
            let base = resolved
                .api_base_url
                .as_deref()
                .unwrap_or(&endpoints.zoom_api_base_url)
                .trim_end_matches('/');
            let (host_user, host_label) = if conn.is_oauth {
                (
                    "me".to_owned(),
                    conn.connected_account
                        .clone()
                        .unwrap_or_else(|| "the Zoom account".to_owned()),
                )
            } else {
                let email = non_empty_str(&conn.config, "hostEmail")
                    .ok_or_else(|| "Zoom connection is missing hostEmail.".to_owned())?
                    .to_owned();
                (email.clone(), email)
            };
            let url = format!("{base}/users/{}/meetings", encode_uri_component(&host_user));
            let topic_src = if request.title.trim().is_empty() {
                "Incident call"
            } else {
                request.title.trim()
            };
            let mut settings = json!({
                "join_before_host": true,
                "jbh_time": 0,
                "waiting_room": false,
            });
            if request.record_and_transcribe {
                settings["auto_recording"] = json!("cloud");
            }
            let start_time = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
            let mut body = json!({
                "topic": truncate_utf16(topic_src, ZOOM_TOPIC_MAX_LENGTH),
                "type": 2,
                "start_time": start_time,
                "duration": 60,
                "timezone": "UTC",
                "settings": settings,
            });
            if let Some(desc) = request
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                body["agenda"] = json!(truncate_utf16(desc, ZOOM_AGENDA_MAX_LENGTH));
            }
            let resp = send_provider_request(
                client
                    .post(&url)
                    .bearer_auth(&resolved.access_token)
                    .header("Accept", "application/json")
                    .json(&body),
                "Zoom meeting request",
            )
            .await?;
            if !resp.ok {
                return Err(zoom_meeting_error(&resp, &host_label, conn.is_oauth));
            }
            let payload = resp.json.as_ref();
            let join_url = payload
                .and_then(|o| o.get("join_url"))
                .and_then(Value::as_str)
                .filter(|u| is_zoom_join_url(u))
                .ok_or_else(|| {
                    "Zoom created the meeting but returned no join link for it.".to_owned()
                })?
                .to_owned();
            let ext_id = payload.and_then(|o| o.get("id")).and_then(|v| {
                v.as_i64()
                    .map(|n| n.to_string())
                    .or_else(|| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned))
            });
            Ok(CreatedVideoCall {
                provider: conn.provider.clone(),
                join_url,
                external_meeting_id: ext_id,
                external_calendar_event_id: None,
                not_recorded: None,
                connection_name: conn.name.clone(),
            })
        }
        "GoogleMeet" => {
            let base = endpoints.google_meet_api_base_url.trim_end_matches('/');
            let url = format!("{base}/spaces");
            let access_type = non_empty_str(&conn.config, "accessType")
                .filter(|access| matches!(*access, "TRUSTED" | "OPEN"))
                .unwrap_or("TRUSTED");
            let mut space = json!({ "accessType": access_type, "entryPointAccess": "ALL" });
            if request.record_and_transcribe {
                space["artifactConfig"] =
                    json!({ "transcriptionConfig": { "autoTranscriptionGeneration": "ON" } });
            }
            let owner_label = if conn.is_oauth {
                conn.connected_account
                    .clone()
                    .unwrap_or_else(|| "the Google Meet account".to_owned())
            } else {
                non_empty_str(&conn.config, "impersonatedUserEmail")
                    .unwrap_or("the Google Workspace user")
                    .to_owned()
            };
            let resp = send_provider_request(
                client
                    .post(&url)
                    .bearer_auth(&resolved.access_token)
                    .header("Accept", "application/json")
                    .json(&json!({ "config": space })),
                "Google Meet request",
            )
            .await?;
            if !resp.ok {
                return Err(google_meeting_error(
                    &resp,
                    &owner_label,
                    conn.is_oauth,
                    resolved.google_delegation_hint.as_deref(),
                ));
            }
            let payload = resp.json.as_ref();
            let join_url = payload
                .and_then(|o| o.get("meetingUri"))
                .and_then(Value::as_str)
                .filter(|u| is_google_meet_url(u))
                .ok_or_else(|| {
                    "Google created the meeting space but returned no join link for it.".to_owned()
                })?
                .to_owned();
            let space_name = payload
                .and_then(|o| o.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            Ok(CreatedVideoCall {
                provider: conn.provider.clone(),
                join_url,
                external_meeting_id: space_name,
                external_calendar_event_id: None,
                not_recorded: None,
                connection_name: conn.name.clone(),
            })
        }
        "MicrosoftTeams" => {
            let graph = endpoints.microsoft_graph_origin.trim_end_matches('/');
            let organizer = if conn.is_oauth {
                TeamsOrganizer {
                    path: "/me".to_owned(),
                    label: conn
                        .connected_account
                        .clone()
                        .unwrap_or_else(|| "the Microsoft Teams account".to_owned()),
                    is_sign_in: true,
                    client_id: None,
                }
            } else {
                let uid = non_empty_str(&conn.config, "organizerUserId").ok_or_else(|| {
                    "Microsoft Teams connection is missing organizerUserId.".to_owned()
                })?;
                TeamsOrganizer {
                    path: format!("/users/{}", encode_uri_component(uid)),
                    label: uid.to_owned(),
                    is_sign_in: false,
                    client_id: non_empty_str(&conn.config, "clientId").map(str::to_owned),
                }
            };
            let lobby_bypass = non_empty_str(&conn.config, "lobbyBypass");
            if !request.record_and_transcribe {
                return create_teams_online_meeting(
                    &client,
                    graph,
                    &resolved.access_token,
                    &organizer,
                    lobby_bypass,
                    request,
                    conn.name.clone(),
                )
                .await;
            }
            match create_teams_calendar_meeting(
                &client,
                TeamsCalendarMeetingParams {
                    graph_origin: graph,
                    access_token: &resolved.access_token,
                    organizer: &organizer,
                    lobby_bypass,
                    request,
                    lookup_delay: endpoints.microsoft_teams_lookup_delay,
                    connection_name: conn.name.clone(),
                },
            )
            .await
            {
                Ok(created) => Ok(created),
                Err(not_recorded) => {
                    let mut fallback = create_teams_online_meeting(
                        &client,
                        graph,
                        &resolved.access_token,
                        &organizer,
                        lobby_bypass,
                        request,
                        conn.name.clone(),
                    )
                    .await?;
                    fallback.not_recorded = Some(not_recorded);
                    Ok(fallback)
                }
            }
        }
        other => Err(format!("A {other} connection cannot start a call.")),
    }
}

pub(super) fn previous_encryption_secret_from_env(env: &EnvSource) -> Option<String> {
    env.previous_encryption_secret()
}

/// Ephemeral (unsaved or edit-overlaid) `VideoCallConnection` settings tested without
/// writing health status columns to the database (`VideoCallConnectionAPI /test`).
#[derive(Debug, Clone)]
pub struct EphemeralVideoCallConnection {
    /// Canonical provider name (`Zoom`, `GoogleMeet`, `MicrosoftTeams`, `CustomLink`).
    pub provider: String,
    /// Optional connection display name.
    pub name: Option<String>,
    /// Whether this connection uses OAuth sign-in tokens rather than AppCredentials.
    pub is_oauth: bool,
    /// Optional OAuth account label for error messages.
    pub connected_account: Option<String>,
    /// Merged non-secret configuration object.
    pub config: Map<String, Value>,
    /// Merged secret credentials object (used only for `AppCredentials`).
    pub secrets: Map<String, Value>,
}

/// Starts a test meeting for unsaved `{ provider, config, secrets }` settings or an existing
/// connection with edit-form overlays, without mutating `lastCallStartedAt` / `lastError`.
pub async fn create_meeting_for_ephemeral_settings(
    endpoints: &VideoCallProviderEndpoints,
    token_store: &UnifiedVideoCallTokenStore,
    conn: &EphemeralVideoCallConnection,
    oauth_connection: Option<(&PgPool, Uuid, Option<Uuid>)>,
    request: &VideoCallMeetingRequest,
) -> Result<CreatedVideoCall, String> {
    let loaded = LoadedConnection {
        provider: conn.provider.clone(),
        name: conn.name.clone(),
        is_oauth: conn.is_oauth,
        connected_account: conn.connected_account.clone(),
        config: conn.config.clone(),
    };
    if loaded.provider == CUSTOM_LINK_PROVIDER {
        return create_custom_link_meeting(&loaded);
    }
    let resolved = if loaded.is_oauth {
        let (pool, connection_id, project_id) = oauth_connection.ok_or_else(|| {
            "An OAuth video call connection requires a saved sign-in to test.".to_owned()
        })?;
        token_store
            .get_access_token(pool, connection_id, project_id, Utc::now())
            .await
            .map_err(|err| err.to_meeting_string())?
    } else {
        token_store
            .get_app_credentials_access_token(
                &loaded.provider,
                &loaded.config,
                &conn.secrets,
                Utc::now(),
            )
            .await
            .map_err(|err| err.to_meeting_string())?
    };
    create_meeting_with_resolved_token(endpoints, &loaded, &resolved, request).await
}

/// Starts a meeting for a saved `VideoCallConnection` using an already-constructed
/// [`UnifiedVideoCallTokenStore`] and PostgreSQL pool, recording `lastCallStartedAt` or
/// `lastError` on the connection row (`VideoCallConnectionAPI /test` without overlays).
pub async fn create_meeting_for_saved_connection(
    pool: &PgPool,
    endpoints: &VideoCallProviderEndpoints,
    token_store: &UnifiedVideoCallTokenStore,
    connection_id: Uuid,
    project_id: Option<Uuid>,
    request: &VideoCallMeetingRequest,
) -> Result<CreatedVideoCall, String> {
    let row = sqlx::query(
        r#"SELECT "projectId", "name", "provider", "authMethod", "connectedAccount", "config"
           FROM "VideoCallConnection"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| err.to_string())?
    .ok_or_else(|| {
        "The video call connection no longer exists. Pick another one, or connect a provider again in Project Settings > Workspace > Video Calls.".to_owned()
    })?;
    if let Some(expected_project) = project_id {
        let row_project: Option<Uuid> = row.try_get("projectId").ok();
        if row_project != Some(expected_project) {
            return Err(
                "The video call connection no longer exists. Pick another one, or connect a provider again in Project Settings > Workspace > Video Calls.".to_owned(),
            );
        }
    }
    let provider = row
        .try_get::<Option<String>, _>("provider")
        .ok()
        .flatten()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Video call connection has no provider.".to_owned())?;
    let auth_method = row
        .try_get::<Option<String>, _>("authMethod")
        .ok()
        .flatten()
        .unwrap_or_else(|| "AppCredentials".to_owned());
    let name = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let connected_account = row
        .try_get::<Option<String>, _>("connectedAccount")
        .ok()
        .flatten()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let config_val: Option<Value> = row.try_get("config").ok().flatten();
    let loaded = LoadedConnection {
        provider,
        name,
        is_oauth: auth_method.eq_ignore_ascii_case("OAuth"),
        connected_account,
        config: parse_json_obj(config_val.as_ref()),
    };
    match create_meeting_with_loaded_connection(
        pool,
        endpoints,
        token_store,
        connection_id,
        project_id,
        &loaded,
        request,
    )
    .await
    {
        Ok(created) => {
            mark_call_started(pool, connection_id).await;
            Ok(created)
        }
        Err(err) => {
            record_call_error(pool, connection_id, &err).await;
            Err(err)
        }
    }
}

/// Starts a call through the saved `VideoCallConnection` (`VideoCallConnectionService.startMeeting`):
/// a new meeting of its provider (Zoom, Google Meet, Microsoft Teams), or the standing link of a
/// Meeting link connection. Always records `lastCallStartedAt` (clearing `lastError`) on success,
/// or `lastError` / `lastErrorAt` on failure (`#15695`).
pub async fn create_meeting_for_connection(
    pool: &PgPool,
    service: &PgService,
    endpoints: &VideoCallProviderEndpoints,
    locks: Option<&Semaphore>,
    connection_id: Uuid,
    project_id: Option<Uuid>,
    request: &VideoCallMeetingRequest,
) -> Result<CreatedVideoCall, String> {
    let conn = load_connection(service, connection_id, project_id).await?;
    let previous_secret = EnvSource::from_process_env()
        .ok()
        .and_then(|env| previous_encryption_secret_from_env(&env));
    let mut token_store = UnifiedVideoCallTokenStore::new(
        endpoints.clone(),
        service.encryption_secret(),
        previous_secret,
    );
    if let Some(sem) = locks {
        token_store = token_store.with_locks(sem.clone());
    }
    match create_meeting_with_loaded_connection(
        pool,
        endpoints,
        &token_store,
        connection_id,
        project_id,
        &conn,
        request,
    )
    .await
    {
        Ok(created) => {
            mark_call_started(pool, connection_id).await;
            Ok(created)
        }
        Err(err) => {
            record_call_error(pool, connection_id, &err).await;
            Err(err)
        }
    }
}

/// Says on the connection that it started a call, and that it works.
pub(super) async fn mark_call_started(pool: &PgPool, connection_id: Uuid) {
    if let Err(err) = sqlx::query(
        r#"UPDATE "VideoCallConnection"
           SET "lastCallStartedAt" = NOW(),
               "lastError" = NULL,
               "lastErrorAt" = NULL,
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .execute(pool)
    .await
    {
        tracing::error!(
            connection_id = %connection_id,
            error = %err,
            "Could not record the outcome of a video call on its connection"
        );
    }
}

/// Records why a connection failed to start a call (`VideoCallConnectionService.recordOutcome`).
pub(super) async fn record_call_error(pool: &PgPool, connection_id: Uuid, error: &str) {
    let formatted = format_last_error(error);
    if let Err(err) = sqlx::query(
        r#"UPDATE "VideoCallConnection"
           SET "lastError" = $2,
               "lastErrorAt" = NOW(),
               "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .bind(&formatted)
    .execute(pool)
    .await
    {
        tracing::error!(
            connection_id = %connection_id,
            error = %err,
            "Could not record the failure of a video call on its connection"
        );
    }
}

/// `EventVideoCall.getSlackTeamId`: the Slack workspace a project's bot was installed into.
pub(crate) async fn slack_team_id(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<String>, String> {
    let team_id: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT COALESCE(NULLIF("miscData" ->> 'teamId', ''), "workspaceProjectId")
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1
             AND "workspaceType" = 'Slack'
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(team_id.flatten().filter(|id| !id.trim().is_empty()))
}

/// `EventVideoCall.getSlackHuddle`: the huddle of the record's Slack channel - the first one a
/// workspace rule created for it (`postUpdatesToWorkspaceChannels`), so the call is held where the
/// record is worked and where the rule invited its responders. Its link, and the channel.
pub(super) async fn record_slack_huddle(
    pool: &PgPool,
    project_id: Uuid,
    record_table: &str,
    record_id: Uuid,
) -> Result<(String, String), DbError> {
    let noun = if record_table == "Incident" {
        "incident"
    } else {
        "alert"
    };
    let query = format!(
        r#"SELECT "postUpdatesToWorkspaceChannels" FROM "{record_table}"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );
    let channels: Option<Option<Value>> = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
        .bind(record_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    let channels = channels.flatten().unwrap_or(Value::Null);
    let slack_channel = channels
        .as_array()
        .into_iter()
        .flatten()
        .find(|channel| {
            channel.get("workspaceType").and_then(Value::as_str) == Some("Slack")
                && channel
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.is_empty())
        })
        .ok_or_else(|| {
            DbError::BadData(format!(
                "This {noun} has no Slack channel. A Slack huddle is held in the {noun}'s own channel, which a Slack notification rule with Create Slack Channel creates."
            ))
        })?;
    let channel_id = slack_channel
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let channel_team_id = slack_channel
        .get("teamId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| is_slack_id(id))
        .map(str::to_owned);
    let team_id = match channel_team_id {
        Some(tid) => tid,
        None => slack_team_id(pool, project_id)
            .await
            .map_err(DbError::Database)?
            .ok_or_else(|| {
                DbError::BadData(
                    "Slack is not connected to this project. Connect it in Project Settings > Workspace > Slack."
                        .to_owned(),
                )
            })?,
    };
    let link = slack_huddle_url(&team_id, channel_id).map_err(DbError::BadData)?;
    Ok((link, channel_id.trim().to_owned()))
}

pub(super) struct LoadedEvent {
    pub(super) project_id: Uuid,
    pub(super) number_display: String,
    pub(super) title: Option<String>,
    pub(super) is_private: bool,
    pub(super) link: String,
}

pub(super) async fn load_event(
    pool: &PgPool,
    dashboard_url: &DashboardUrl,
    is_incident: bool,
    record_id: Uuid,
) -> Result<LoadedEvent, DbError> {
    let (table, noun, number_col, prefix_col, segment) = if is_incident {
        (
            "Incident",
            "Incident",
            "incidentNumber",
            "incidentNumberWithPrefix",
            "incidents",
        )
    } else {
        (
            "Alert",
            "Alert",
            "alertNumber",
            "alertNumberWithPrefix",
            "alerts",
        )
    };
    let sql = format!(
        r#"SELECT "projectId", "title", "isPrivate", "{number_col}", "{prefix_col}"
           FROM "{table}"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(record_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?
        .ok_or_else(|| DbError::BadData(format!("{noun} not found.")))?;
    let project_id: Uuid = row
        .try_get("projectId")
        .map_err(|_| DbError::BadData(format!("{noun} not found.")))?;
    let title: Option<String> = row.try_get("title").ok().flatten();
    let is_private: bool = row.try_get::<Option<bool>, _>("isPrivate").ok().flatten() == Some(true);
    let number: Option<i64> = row
        .try_get::<Option<i64>, _>(number_col)
        .ok()
        .flatten()
        .or_else(|| {
            row.try_get::<Option<i32>, _>(number_col)
                .ok()
                .flatten()
                .map(i64::from)
        });
    let with_prefix: Option<String> = row
        .try_get::<Option<String>, _>(prefix_col)
        .ok()
        .flatten()
        .filter(|s| !s.is_empty());
    let number_display = with_prefix.unwrap_or_else(|| match number {
        Some(n) => format!("#{n}"),
        None => "#".to_owned(),
    });
    let link = dashboard_url.add_route(&format!("/{project_id}/{segment}/{record_id}"));
    Ok(LoadedEvent {
        project_id,
        number_display,
        title,
        is_private,
        link,
    })
}

/// The providers a call is held with (`AllVideoCallProviders`).
pub(super) const VIDEO_CALL_PROVIDERS: [&str; 5] = [
    "Zoom",
    "GoogleMeet",
    "MicrosoftTeams",
    SLACK_HUDDLE_PROVIDER,
    CUSTOM_LINK_PROVIDER,
];

/// The hooks of `IncidentVideoCall` and `AlertVideoCall` that fill a call in before it is saved
/// (`EventVideoCall.prepare`, `#14449` Finding 3, `#14888`, `#15695`): a call from one of the
/// project's video call connections starts a meeting there, or takes the connection's standing
/// link; a Slack huddle is the huddle of the record's own Slack channel; anything else is a link
/// a person gave. Whatever a request says, the meeting and the rule are OneUptime's to name, so
/// a request cannot dress a link up as the incident's Zoom meeting or its Slack huddle.
#[derive(Debug, Clone)]
pub struct VideoCallCreateHooks {
    pub(super) endpoints: VideoCallProviderEndpoints,
    pub(super) locks: Option<Semaphore>,
    pub(super) is_incident: bool,
}

impl VideoCallCreateHooks {
    /// Constructs hooks for `IncidentVideoCall` using env endpoints.
    pub fn for_incidents() -> Self {
        Self {
            endpoints: VideoCallProviderEndpoints::from_env(),
            locks: None,
            is_incident: true,
        }
    }

    /// Constructs hooks for `AlertVideoCall` using env endpoints.
    pub fn for_alerts() -> Self {
        Self {
            endpoints: VideoCallProviderEndpoints::from_env(),
            locks: None,
            is_incident: false,
        }
    }

    /// Constructs hooks with explicit provider endpoints (for live tests against mock servers).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_endpoints(endpoints: VideoCallProviderEndpoints, is_incident: bool) -> Self {
        Self {
            endpoints,
            locks: None,
            is_incident,
        }
    }

    /// Wires a distributed Valkey [`Semaphore`] to serialize per-account OAuth token refreshes.
    pub fn with_locks(mut self, locks: Semaphore) -> Self {
        self.locks = Some(locks);
        self
    }

    /// The table of the record a call is of.
    pub(super) fn record_table(&self) -> (&'static str, &'static str) {
        if self.is_incident {
            ("Incident", "incidentId")
        } else {
            ("Alert", "alertId")
        }
    }

    /// A call of the record's Slack channel: its huddle. OneUptime's own write - the rule
    /// executor's, which built the link from the channel it posted to - is trusted with it, once
    /// it is a huddle's link.
    pub(super) async fn hold_in_slack_huddle(
        &self,
        pool: &PgPool,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let given_link = non_empty_str(&create_by.data, "joinUrl").map(str::to_owned);
        let title = truncate_title(non_empty_str(&create_by.data, "title"))
            .unwrap_or_else(|| SLACK_HUDDLE_TITLE.to_owned());
        create_by
            .data
            .insert("title".to_owned(), Value::String(title));
        if let Some(link) = given_link.filter(|_| is_server_write(&create_by.props)) {
            if !is_slack_huddle_link(&link) {
                return Err(DbError::BadData(
                    "A Slack huddle's join link must be a Slack huddle link.".to_owned(),
                ));
            }
            return Ok(OnCreate::new(create_by));
        }
        let (record_table, record_column) = self.record_table();
        let ids = (
            non_empty_str(&create_by.data, "projectId").and_then(|id| Uuid::parse_str(id).ok()),
            non_empty_str(&create_by.data, record_column).and_then(|id| Uuid::parse_str(id).ok()),
        );
        let (Some(project_id), Some(record_id)) = ids else {
            return Err(DbError::BadData(format!("{record_table} ID is required.")));
        };
        let (link, channel_id) =
            record_slack_huddle(pool, project_id, record_table, record_id).await?;
        create_by.data.insert(
            "provider".to_owned(),
            Value::String(SLACK_HUDDLE_PROVIDER.to_owned()),
        );
        create_by
            .data
            .insert("joinUrl".to_owned(), Value::String(link));
        create_by
            .data
            .insert("externalMeetingId".to_owned(), Value::String(channel_id));
        Ok(OnCreate::new(create_by))
    }

    /// A call from one of the project's connections: a new meeting of its provider, or its
    /// standing link (`EventVideoCall.prepare` + `IncidentVideoCallService.onCreateSuccess` watch/notRecorded).
    pub(super) async fn start_from_connection(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        mut create_by: CreateBy,
        conn_id: Uuid,
    ) -> Result<OnCreate, DbError> {
        let (event_noun, record_column) = self.record_table();
        let record_id = relation_id::read_consistent(
            &create_by.data,
            &[
                record_column,
                if self.is_incident {
                    "incident"
                } else {
                    "alert"
                },
            ],
            event_noun,
        )?
        .and_then(|s| Uuid::parse_str(&s).ok())
        .ok_or_else(|| DbError::BadData(format!("{event_noun} ID is required.")))?;

        let event = load_event(
            pool,
            &self.endpoints.dashboard_url,
            self.is_incident,
            record_id,
        )
        .await?;

        let (request_title, request_description) = meeting_request_text(
            event_noun,
            &event.number_display,
            (!event.is_private)
                .then_some(event.title.as_deref())
                .flatten(),
            &event.link,
        );

        let record_and_transcribe = if self.is_incident {
            match sqlx::query_scalar::<_, Option<bool>>(
                r#"SELECT "recordAndTranscribeIncidentCalls"
                   FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(event.project_id)
            .fetch_optional(pool)
            .await
            {
                Ok(val) => val.flatten().unwrap_or(false),
                Err(error) => {
                    tracing::error!(
                        project_id = %event.project_id,
                        incident_id = %record_id,
                        %error,
                        "Could not read whether incident calls are recorded; starting the call without recording"
                    );
                    false
                }
            }
        } else {
            false
        };

        let meeting_request = VideoCallMeetingRequest {
            title: request_title.clone(),
            description: Some(request_description),
            record_and_transcribe,
        };

        let created = create_meeting_for_connection(
            pool,
            ctx.service,
            &self.endpoints,
            self.locks.as_ref(),
            conn_id,
            Some(event.project_id),
            &meeting_request,
        )
        .await
        .map_err(DbError::BadData)?;

        let final_title = truncate_title(non_empty_str(&create_by.data, "title")).or_else(|| {
            let fallback = if created.provider == CUSTOM_LINK_PROVIDER {
                created.connection_name.as_deref()
            } else {
                Some(request_title.as_str())
            };
            truncate_title(fallback)
        });
        match final_title {
            Some(title) => {
                create_by
                    .data
                    .insert("title".to_owned(), Value::String(title));
            }
            None => {
                create_by.data.remove("title");
            }
        }

        let can_ask_for_transcript = match created.provider.as_str() {
            "Zoom" | "GoogleMeet" => created.external_meeting_id.is_some(),
            "MicrosoftTeams" => {
                created.external_meeting_id.is_some()
                    && created.external_calendar_event_id.is_some()
            }
            _ => false,
        };

        create_by.data.insert(
            "provider".to_owned(),
            Value::String(created.provider.clone()),
        );
        create_by
            .data
            .insert("joinUrl".to_owned(), Value::String(created.join_url));
        create_by.data.insert(
            "videoCallConnectionId".to_owned(),
            Value::String(conn_id.to_string()),
        );
        create_by.data.remove("videoCallConnection");
        if let Some(ext_id) = created.external_meeting_id {
            create_by
                .data
                .insert("externalMeetingId".to_owned(), Value::String(ext_id));
        } else {
            create_by.data.remove("externalMeetingId");
        }
        if let Some(cal_id) = created.external_calendar_event_id {
            create_by
                .data
                .insert("externalCalendarEventId".to_owned(), Value::String(cal_id));
        }

        if self.is_incident && record_and_transcribe {
            if let Some(not_recorded) = created.not_recorded {
                tracing::warn!(
                    project_id = %event.project_id,
                    incident_id = %record_id,
                    provider = %created.provider,
                    reason = %not_recorded.reason.as_str(),
                    "The incident's {} call started without being recorded: {}",
                    created.provider,
                    not_recorded.message
                );
                create_by.data.insert(
                    "transcriptFetchStatus".to_owned(),
                    Value::String("Stopped".to_owned()),
                );
                create_by.data.insert(
                    "transcriptFetchReason".to_owned(),
                    Value::String(not_recorded.reason.as_str().to_owned()),
                );
                create_by.data.insert(
                    "transcriptFetchCheckedAt".to_owned(),
                    Value::String(Utc::now().to_rfc3339()),
                );
                create_by
                    .data
                    .insert("transcriptFetchNextAttemptAt".to_owned(), Value::Null);
            } else if can_ask_for_transcript {
                create_by.data.insert(
                    "transcriptFetchStatus".to_owned(),
                    Value::String("Waiting".to_owned()),
                );
                create_by
                    .data
                    .insert("transcriptFetchReason".to_owned(), Value::Null);
                create_by.data.insert(
                    "transcriptFetchNextAttemptAt".to_owned(),
                    Value::String((Utc::now() + FIRST_TRANSCRIPT_FETCH_AFTER).to_rfc3339()),
                );
            }
        }
        Ok(OnCreate::new(create_by))
    }
}

/// A link of one's own: whatever its host, a `CustomLink` - unless OneUptime's own write says
/// which provider it is.
pub(super) fn take_own_link(
    mut create_by: CreateBy,
    provider: Option<&str>,
) -> Result<OnCreate, DbError> {
    let server_write = is_server_write(&create_by.props);
    if !server_write && provider.is_some_and(|provider| provider != CUSTOM_LINK_PROVIDER) {
        return Err(DbError::BadData(
            "To start a Zoom, Google Meet or Microsoft Teams call, pick one of the project's video call connections. To add a link of your own, leave the provider out.".to_owned(),
        ));
    }
    let link = create_by
        .data
        .get("joinUrl")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    validate_meeting_link(&link, "Join link").map_err(DbError::BadData)?;
    let provider = provider
        .filter(|_| server_write)
        .unwrap_or(CUSTOM_LINK_PROVIDER);
    create_by
        .data
        .insert("provider".to_owned(), Value::String(provider.to_owned()));
    create_by.data.insert(
        "joinUrl".to_owned(),
        Value::String(ou_model_hooks::js::trim(&link).to_owned()),
    );
    match truncate_title(non_empty_str(&create_by.data, "title")) {
        Some(title) => create_by
            .data
            .insert("title".to_owned(), Value::String(title)),
        None => create_by.data.remove("title"),
    };
    Ok(OnCreate::new(create_by))
}

#[async_trait]
impl ModelHooks for VideoCallCreateHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let server_write = is_server_write(&create_by.props);
        if !server_write {
            // OneUptime says which meeting and which rule; a request does not.
            for column in [
                "externalMeetingId",
                "workspaceNotificationRuleId",
                "workspaceNotificationRule",
            ] {
                create_by.data.remove(column);
            }
        } else if let Some(rule_id) = relation_id::read_consistent(
            &create_by.data,
            &["workspaceNotificationRuleId", "workspaceNotificationRule"],
            "Workspace Notification Rule",
        )? {
            create_by.data.insert(
                "workspaceNotificationRuleId".to_owned(),
                Value::String(rule_id),
            );
            create_by.data.remove("workspaceNotificationRule");
        }
        // Only a meeting OneUptime starts is ever on a calendar.
        create_by.data.remove("externalCalendarEventId");
        let provider = non_empty_str(&create_by.data, "provider").map(str::to_owned);
        if provider
            .as_deref()
            .is_some_and(|provider| !VIDEO_CALL_PROVIDERS.contains(&provider))
        {
            return Err(DbError::BadData(
                "Provider must be one of Zoom, GoogleMeet, MicrosoftTeams, SlackHuddle or CustomLink.".to_owned(),
            ));
        }
        let conn_id_raw = relation_id::read_consistent(
            &create_by.data,
            &["videoCallConnectionId", "videoCallConnection"],
            "Video Call Connection",
        )?;
        let conn_id = conn_id_raw.as_deref().and_then(|s| Uuid::parse_str(s).ok());
        if conn_id.is_none() {
            create_by.data.remove("videoCallConnection");
        }
        let needs_database =
            conn_id.is_some() || provider.as_deref() == Some(SLACK_HUDDLE_PROVIDER);
        let pool = match ctx.service.primary_pool() {
            Some(pool) => pool,
            None if needs_database => {
                return Err(DbError::Database(
                    "A video call cannot be started without the database.".to_owned(),
                ))
            }
            None => return take_own_link(create_by, provider.as_deref()),
        };
        if let Some(conn_id) = conn_id {
            return self
                .start_from_connection(ctx, pool, create_by, conn_id)
                .await;
        }
        if provider.as_deref() == Some(SLACK_HUDDLE_PROVIDER) {
            return self.hold_in_slack_huddle(pool, create_by).await;
        }
        take_own_link(create_by, provider.as_deref())
    }
}
