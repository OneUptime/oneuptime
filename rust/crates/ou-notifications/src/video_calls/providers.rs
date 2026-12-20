use super::*;

pub(super) async fn load_connection(
    service: &PgService,
    connection_id: Uuid,
    project_id: Option<Uuid>,
) -> Result<LoadedConnection, String> {
    let table = find_table("VideoCallConnection")
        .ok_or_else(|| "VideoCallConnection table metadata unavailable.".to_owned())?;
    let row = service
        .find_one_by_id(table, connection_id, None, &InteractionProps::root())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            "The video call connection no longer exists. Pick another one, or connect a provider again in Project Settings > Workspace > Video Calls.".to_owned()
        })?;
    if let Some(expected_project) = project_id {
        let row_project = row
            .get("projectId")
            .and_then(relation_id::read)
            .and_then(|s| Uuid::parse_str(&s).ok());
        if row_project != Some(expected_project) {
            return Err(
                "The video call connection no longer exists. Pick another one, or connect a provider again in Project Settings > Workspace > Video Calls.".to_owned(),
            );
        }
    }
    let provider = non_empty_str(&row, "provider")
        .ok_or_else(|| "Video call connection has no provider.".to_owned())?
        .to_owned();
    let auth_method = non_empty_str(&row, "authMethod").unwrap_or("AppCredentials");
    Ok(LoadedConnection {
        provider,
        name: non_empty_str(&row, "name").map(str::to_owned),
        is_oauth: auth_method.eq_ignore_ascii_case("OAuth"),
        connected_account: non_empty_str(&row, "connectedAccount").map(str::to_owned),
        connected_account_id: non_empty_str(&row, "connectedAccountId").map(str::to_owned),
        config: parse_json_obj(row.get("config")),
        secrets: parse_json_obj(row.get("secrets")),
    })
}

pub(super) struct ResolvedToken {
    pub(super) access_token: String,
    pub(super) api_base: Option<String>,
    pub(super) google_delegation_hint: Option<String>,
}

pub(super) async fn resolve_oauth_token(
    service: &PgService,
    endpoints: &VideoCallProviderEndpoints,
    account_locks: &parking_lot::Mutex<HashMap<String, Arc<Mutex<()>>>>,
    connection_id: Uuid,
    conn: &LoadedConnection,
    client: &reqwest::Client,
) -> Result<ResolvedToken, String> {
    let now = Utc::now();
    if let Some(fresh) = has_fresh_token(&conn.secrets, now) {
        let api_base = conn
            .secrets
            .get("apiBaseUrl")
            .and_then(Value::as_str)
            .map(str::to_owned);
        return Ok(ResolvedToken {
            access_token: fresh,
            api_base,
            google_delegation_hint: None,
        });
    }

    let lock_key = format!(
        "{}:{}",
        conn.provider,
        conn.connected_account_id
            .clone()
            .unwrap_or_else(|| connection_id.to_string())
    );
    let mutex = {
        let mut guard = account_locks.lock();
        guard
            .entry(lock_key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    };
    let _lock = mutex.lock().await;

    let table = find_table("VideoCallConnection")
        .ok_or_else(|| "VideoCallConnection table metadata unavailable.".to_owned())?;
    let latest_row = service
        .find_one_by_id(table, connection_id, None, &InteractionProps::root())
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Video call connection not found.".to_owned())?;
    let mut latest_secrets = parse_json_obj(latest_row.get("secrets"));
    if let Some(fresh) = has_fresh_token(&latest_secrets, now) {
        let api_base = latest_secrets
            .get("apiBaseUrl")
            .and_then(Value::as_str)
            .map(str::to_owned);
        return Ok(ResolvedToken {
            access_token: fresh,
            api_base,
            google_delegation_hint: None,
        });
    }

    let refresh_token = latest_secrets
        .get("refreshToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "This {} connection has no refresh token. Reconnect it in Project Settings > Workspace > Video Calls.",
                conn.provider
            )
        })?
        .to_owned();
    let scope = latest_secrets
        .get("scope")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let (access_token, new_refresh, expires_in, new_scope, api_base) = refresh_oauth_token(
        client,
        endpoints,
        &conn.provider,
        &refresh_token,
        scope.as_deref(),
    )
    .await?;

    let exp_at = now + ChronoDuration::seconds(expires_in);
    latest_secrets.insert(
        "accessToken".to_owned(),
        Value::String(access_token.clone()),
    );
    latest_secrets.insert("refreshToken".to_owned(), Value::String(new_refresh));
    latest_secrets.insert(
        "accessTokenExpiresAt".to_owned(),
        Value::String(exp_at.to_rfc3339()),
    );
    latest_secrets.insert(
        "tokensRefreshedAt".to_owned(),
        Value::String(now.to_rfc3339()),
    );
    if let Some(sc) = new_scope {
        latest_secrets.insert("scope".to_owned(), Value::String(sc));
    }
    if let Some(ref ab) = api_base {
        latest_secrets.insert("apiBaseUrl".to_owned(), Value::String(ab.clone()));
    }
    let secrets_json = serde_json::to_string(&Value::Object(latest_secrets))
        .map_err(|e| format!("Failed serializing rotated video call tokens: {e}"))?;

    let mut query = Map::new();
    if let Some(ref acct) = conn.connected_account_id {
        query.insert("provider".to_owned(), Value::String(conn.provider.clone()));
        query.insert("authMethod".to_owned(), Value::String("OAuth".to_owned()));
        query.insert("connectedAccountId".to_owned(), Value::String(acct.clone()));
    } else {
        query.insert("_id".to_owned(), Value::String(connection_id.to_string()));
    }
    let mut data = Map::new();
    data.insert("secrets".to_owned(), Value::String(secrets_json));
    data.insert("lastError".to_owned(), Value::Null);
    data.insert("lastErrorAt".to_owned(), Value::Null);
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    let _ = service
        .update_by(table, UpdateBy::new(query, data, props))
        .await;

    Ok(ResolvedToken {
        access_token,
        api_base,
        google_delegation_hint: None,
    })
}

pub(super) async fn refresh_oauth_token(
    client: &reqwest::Client,
    endpoints: &VideoCallProviderEndpoints,
    provider: &str,
    refresh_token: &str,
    scope: Option<&str>,
) -> Result<(String, String, i64, Option<String>, Option<String>), String> {
    let req = match provider {
        "Zoom" => {
            let (Some(cid), Some(csec)) = (
                endpoints.zoom_client_id.as_deref(),
                endpoints.zoom_client_secret.as_deref(),
            ) else {
                return Err("Zoom OAuth app credentials are not configured.".to_owned());
            };
            let basic = BASE64_STANDARD.encode(format!("{cid}:{csec}"));
            client
                .post(&endpoints.zoom_token_url)
                .header("Authorization", format!("Basic {basic}"))
                .header("Accept", "application/json")
                .form(&[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh_token),
                ])
        }
        "GoogleMeet" => {
            let (Some(cid), Some(csec)) = (
                endpoints.google_client_id.as_deref(),
                endpoints.google_client_secret.as_deref(),
            ) else {
                return Err("Google Meet OAuth app credentials are not configured.".to_owned());
            };
            client
                .post(&endpoints.google_token_url)
                .header("Accept", "application/json")
                .form(&[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh_token),
                    ("client_id", cid),
                    ("client_secret", csec),
                ])
        }
        "MicrosoftTeams" => {
            let (Some(cid), Some(csec)) = (
                endpoints.microsoft_client_id.as_deref(),
                endpoints.microsoft_client_secret.as_deref(),
            ) else {
                return Err("Microsoft Teams OAuth app credentials are not configured.".to_owned());
            };
            let tenant = endpoints
                .microsoft_tenant_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("organizations");
            let token_url = format!(
                "{}/{}/oauth2/v2.0/token",
                endpoints.microsoft_sign_in_origin.trim_end_matches('/'),
                encode_uri_component(tenant)
            );
            let default_scope = format!(
                "openid profile email offline_access {}/OnlineMeetings.ReadWrite",
                endpoints.microsoft_graph_origin.trim_end_matches('/')
            );
            let sc = scope
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&default_scope);
            client
                .post(&token_url)
                .header("Accept", "application/json")
                .form(&[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", refresh_token),
                    ("client_id", cid),
                    ("client_secret", csec),
                    ("scope", sc),
                ])
        }
        other => return Err(format!("Unsupported video call provider: {other}")),
    };

    let resp = send_provider_request(req, &format!("{provider} token refresh")).await?;
    if !resp.ok {
        return Err(format!(
            "{provider} token refresh returned HTTP {}: {}",
            resp.status,
            summarize_error_body(&resp)
        ));
    }
    let body = resp
        .json
        .ok_or_else(|| format!("{provider} token refresh response missing access_token."))?;
    let access_token = body
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{provider} token refresh response missing access_token."))?
        .to_owned();
    let new_refresh = body
        .get("refresh_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(refresh_token)
        .to_owned();
    let expires_in = body
        .get("expires_in")
        .and_then(Value::as_i64)
        .filter(|&n| n > 0)
        .unwrap_or(3600);
    let new_scope = body
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let api_base = if provider == "Zoom" {
        Some(zoom_api_base_url(
            body.get("api_url").and_then(Value::as_str),
            &endpoints.zoom_api_base_url,
        ))
    } else {
        None
    };
    Ok((access_token, new_refresh, expires_in, new_scope, api_base))
}

pub(super) fn zoom_token_error(resp: &ProviderHttpResponse) -> String {
    let error_code = read_error_code(resp.json.as_ref()).to_ascii_lowercase();
    let summary = summarize_error_body(resp);
    if error_code == "invalid_client" || resp.status == 401 {
        return format!(
            "Zoom rejected the Client ID or Client secret. Copy both again from the App Credentials page of your Server-to-Server OAuth app. ({summary})"
        );
    }
    if resp.status == 400 {
        return format!(
            "Zoom could not issue a token for this app. Check the Account ID, and that the Server-to-Server OAuth app is activated. ({summary})"
        );
    }
    format!(
        "Zoom could not issue a token (HTTP {}): {summary}",
        resp.status
    )
}

pub(super) fn google_token_error(
    resp: &ProviderHttpResponse,
    impersonated_email: &str,
    delegation_hint: &str,
) -> String {
    let error_code = read_error_code(resp.json.as_ref()).to_ascii_lowercase();
    let summary = summarize_error_body(resp);
    if error_code == "unauthorized_client" || error_code == "access_denied" {
        return format!(
            "Google did not let the service account act as {impersonated_email}. {delegation_hint} ({summary})"
        );
    }
    if error_code == "invalid_grant" {
        let lower = summary.to_ascii_lowercase();
        if lower.contains("signature")
            || lower.contains("not found")
            || lower.contains("disabled")
            || lower.contains("deleted")
        {
            return format!(
                "Google rejected the service account key - it may have been deleted or disabled. Create a new JSON key for the service account and paste it here. ({summary})"
            );
        }
        return format!(
            "Google rejected the user to create meetings as. Check that {impersonated_email} is an active user of your Google Workspace. ({summary})"
        );
    }
    format!(
        "Google could not issue a token for the service account (HTTP {}): {summary}",
        resp.status
    )
}

pub(super) fn teams_token_error(resp: &ProviderHttpResponse) -> String {
    let summary = summarize_error_body(resp);
    let lower = summary.to_ascii_lowercase();
    if lower.contains("aadsts7000215")
        || lower.contains("aadsts7000222")
        || lower.contains("invalid_client")
    {
        return format!(
            "Microsoft Entra rejected the client secret. Use the secret's Value, not its Secret ID, and check that it has not expired. ({summary})"
        );
    }
    if lower.contains("aadsts700016") {
        return format!(
            "Microsoft Entra has no application with this Application (client) ID in the tenant. Check the client ID and the Directory (tenant) ID. ({summary})"
        );
    }
    if lower.contains("aadsts90002") || lower.contains("aadsts900023") {
        return format!(
            "Microsoft Entra has no tenant with this Directory (tenant) ID. Copy it again from the app registration's Overview page. ({summary})"
        );
    }
    format!(
        "Microsoft Entra could not issue a token for the app registration (HTTP {}): {summary}",
        resp.status
    )
}

pub(super) async fn fetch_app_credentials_token(
    client: &reqwest::Client,
    endpoints: &VideoCallProviderEndpoints,
    provider: &str,
    config: &Map<String, Value>,
    secrets: &Map<String, Value>,
) -> Result<ResolvedToken, String> {
    let trimmed_field = |k: &str| {
        non_empty_str(secrets, k)
            .or_else(|| non_empty_str(config, k))
            .map(str::to_owned)
    };
    let secret_field = |k: &str| {
        raw_non_empty_str(secrets, k)
            .or_else(|| raw_non_empty_str(config, k))
            .map(str::to_owned)
    };
    match provider {
        "Zoom" => {
            let account_id = trimmed_field("accountId")
                .ok_or_else(|| "Zoom app is missing accountId.".to_owned())?;
            let client_id = trimmed_field("clientId")
                .ok_or_else(|| "Zoom app is missing clientId.".to_owned())?;
            let client_secret = secret_field("clientSecret")
                .ok_or_else(|| "Zoom app is missing clientSecret.".to_owned())?;
            let basic = BASE64_STANDARD.encode(format!("{client_id}:{client_secret}"));
            let resp = send_provider_request(
                client
                    .post(&endpoints.zoom_token_url)
                    .header("Authorization", format!("Basic {basic}"))
                    .header("Accept", "application/json")
                    .form(&[
                        ("grant_type", "account_credentials"),
                        ("account_id", account_id.as_str()),
                    ]),
                "Zoom token request",
            )
            .await?;
            if !resp.ok {
                return Err(zoom_token_error(&resp));
            }
            let body = resp
                .json
                .ok_or_else(|| "Zoom returned no access token.".to_owned())?;
            let token = body
                .get("access_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Zoom returned no access token.".to_owned())?
                .to_owned();
            let api_base = zoom_api_base_url(
                body.get("api_url").and_then(Value::as_str),
                &endpoints.zoom_api_base_url,
            );
            Ok(ResolvedToken {
                access_token: token,
                api_base: Some(api_base),
                google_delegation_hint: None,
            })
        }
        "GoogleMeet" => {
            let service_account_json = secret_field("serviceAccountJson")
                .ok_or_else(|| "Service account JSON key is not valid JSON. Paste the whole key file you downloaded from Google Cloud.".to_owned())?;
            let impersonated_email = trimmed_field("impersonatedUserEmail").ok_or_else(|| {
                "Google Meet connection is missing impersonatedUserEmail.".to_owned()
            })?;
            let (key, key_pair) = parse_google_service_account_json(&service_account_json)?;
            let delegation_hint = google_delegation_hint(&key.client_id);
            let assertion = sign_google_service_account_jwt(
                &key,
                &key_pair,
                &impersonated_email,
                Utc::now().timestamp(),
            )?;
            // In production `endpoints.google_token_url` is Google's default, so `key.token_uri`
            // (already validated on a Google host) is used; tests override `google_token_url`.
            let post_url = if endpoints.google_token_url != DEFAULT_GOOGLE_TOKEN_URL {
                endpoints.google_token_url.as_str()
            } else {
                key.token_uri.as_str()
            };
            let resp = send_provider_request(
                client
                    .post(post_url)
                    .header("Accept", "application/json")
                    .form(&[
                        ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                        ("assertion", assertion.as_str()),
                    ]),
                "Google token request",
            )
            .await?;
            if !resp.ok {
                return Err(google_token_error(
                    &resp,
                    &impersonated_email,
                    &delegation_hint,
                ));
            }
            let body = resp
                .json
                .ok_or_else(|| "Google returned no access token.".to_owned())?;
            let token = body
                .get("access_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Google returned no access token.".to_owned())?
                .to_owned();
            Ok(ResolvedToken {
                access_token: token,
                api_base: None,
                google_delegation_hint: Some(delegation_hint),
            })
        }
        "MicrosoftTeams" => {
            let tenant_id = trimmed_field("tenantId")
                .ok_or_else(|| "Microsoft Teams app is missing tenantId.".to_owned())?;
            let client_id = trimmed_field("clientId")
                .ok_or_else(|| "Microsoft Teams app is missing clientId.".to_owned())?;
            let client_secret = secret_field("clientSecret")
                .ok_or_else(|| "Microsoft Teams app is missing clientSecret.".to_owned())?;
            let token_url = format!(
                "{}/{}/oauth2/v2.0/token",
                endpoints.microsoft_sign_in_origin.trim_end_matches('/'),
                encode_uri_component(&tenant_id)
            );
            let scope = format!(
                "{}/.default",
                endpoints.microsoft_graph_origin.trim_end_matches('/')
            );
            let resp = send_provider_request(
                client
                    .post(&token_url)
                    .header("Accept", "application/json")
                    .form(&[
                        ("client_id", client_id.as_str()),
                        ("client_secret", client_secret.as_str()),
                        ("scope", scope.as_str()),
                        ("grant_type", "client_credentials"),
                    ]),
                "Microsoft Entra token request",
            )
            .await?;
            if !resp.ok {
                return Err(teams_token_error(&resp));
            }
            let body = resp
                .json
                .ok_or_else(|| "Microsoft Entra returned no access token.".to_owned())?;
            let token = body
                .get("access_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Microsoft Entra returned no access token.".to_owned())?
                .to_owned();
            Ok(ResolvedToken {
                access_token: token,
                api_base: None,
                google_delegation_hint: None,
            })
        }
        other => Err(format!("Unsupported video call provider: {other}")),
    }
}

pub(super) fn zoom_meeting_error(
    resp: &ProviderHttpResponse,
    host_label: &str,
    is_sign_in: bool,
) -> String {
    let error_code = read_error_code(resp.json.as_ref());
    let summary = summarize_error_body(resp);
    if error_code == "4711"
        || summary
            .to_ascii_lowercase()
            .contains("does not contain scopes")
    {
        if is_sign_in {
            return format!(
                "This OneUptime server's Zoom app is missing the {ZOOM_OAUTH_MEETING_SCOPE} scope. Ask your server administrator to add it on the app's Scopes page, then reconnect Zoom. ({summary})"
            );
        }
        return format!(
            "The Zoom app is missing the {ZOOM_MEETING_SCOPE} scope (or {ZOOM_CLASSIC_MEETING_SCOPE} on an older app). Add it on the app's Scopes page and activate the app again. ({summary})"
        );
    }
    if error_code == "1001" || resp.status == 404 {
        if is_sign_in {
            return format!(
                "Zoom no longer has the user {host_label} that OneUptime signed in as. Reconnect Zoom in Project Settings > Workspace > Video Calls. ({summary})"
            );
        }
        return format!(
            "Zoom has no user {host_label} in the account this app belongs to. Set the meeting host to a licensed user of that account. ({summary})"
        );
    }
    if error_code == "124" || resp.status == 401 {
        if is_sign_in {
            return format!(
                "Zoom no longer accepts OneUptime's sign-in for {host_label}. Reconnect Zoom in Project Settings > Workspace > Video Calls. ({summary})"
            );
        }
        return format!(
            "Zoom rejected the access token for this app. Check that the Server-to-Server OAuth app is still activated. ({summary})"
        );
    }
    if resp.status == 429 {
        return format!(
            "Zoom is limiting how many meetings this account can create right now. Try again in a minute. ({summary})"
        );
    }
    format!(
        "Zoom could not create the meeting (HTTP {}): {summary}",
        resp.status
    )
}

pub(super) fn google_meeting_error(
    resp: &ProviderHttpResponse,
    owner_label: &str,
    is_sign_in: bool,
    delegation_hint: Option<&str>,
) -> String {
    let error_code = read_error_code(resp.json.as_ref());
    let summary = summarize_error_body(resp);
    let lower_summary = summary.to_ascii_lowercase();
    if resp.body_text.contains("SERVICE_DISABLED")
        || lower_summary.contains("has not been used in project")
        || lower_summary.contains("is disabled")
    {
        if is_sign_in {
            return format!(
                "The Google Meet REST API is not enabled for the Google Cloud project of this OneUptime server's Google app. Ask your server administrator to enable it under APIs & Services. ({summary})"
            );
        }
        return format!(
            "The Google Meet REST API is not enabled for the service account's Google Cloud project. Enable it in the Google Cloud console under APIs & Services, then try again. ({summary})"
        );
    }
    if is_sign_in && resp.status == 401 {
        return format!(
            "Google no longer accepts OneUptime's sign-in for {owner_label}. Reconnect Google Meet in Project Settings > Workspace > Video Calls. ({summary})"
        );
    }
    let code_or_status = if error_code.is_empty() {
        resp.status.to_string()
    } else {
        error_code
    };
    if is_sign_in && resp.status == 403 {
        return format!(
            "Google did not allow {owner_label} to create a meeting space. Check that the account can use Google Meet, then reconnect Google Meet in Project Settings > Workspace > Video Calls. ({code_or_status}: {summary})"
        );
    }
    if resp.status == 401 || resp.status == 403 {
        let hint = delegation_hint.unwrap_or_default();
        return format!(
            "Google did not allow {owner_label} to create a meeting space. Check that the user has Google Meet and that {hint} ({code_or_status}: {summary})"
        );
    }
    format!(
        "Google could not create the meeting space (HTTP {}): {summary}",
        resp.status
    )
}

pub(super) struct TeamsOrganizer {
    pub(super) path: String,
    pub(super) label: String,
    pub(super) is_sign_in: bool,
    pub(super) client_id: Option<String>,
}

pub(super) fn teams_lobby_bypass_settings(lobby_bypass: Option<&str>) -> Value {
    let scope = lobby_bypass
        .filter(|s| matches!(*s, "organization" | "everyone"))
        .unwrap_or("organization");
    json!({
        "scope": scope,
        "isDialInBypassEnabled": true,
    })
}

pub(super) fn teams_subject(title: &str) -> String {
    let trimmed = title.trim();
    let subject = if trimmed.is_empty() {
        "Incident call"
    } else {
        trimmed
    };
    truncate_utf16(subject, TEAMS_SUBJECT_MAX_LENGTH)
}

pub(super) fn teams_meeting_error(
    resp: &ProviderHttpResponse,
    organizer: &TeamsOrganizer,
) -> String {
    let summary = summarize_error_body(resp);
    if organizer.is_sign_in {
        if resp.status == 401 {
            return format!(
                "Microsoft no longer accepts OneUptime's sign-in for {}. Reconnect Microsoft Teams in Project Settings > Workspace > Video Calls. ({summary})",
                organizer.label
            );
        }
        if resp.status == 403 || resp.status == 404 {
            return format!(
                "Microsoft Graph did not let {} create a Teams meeting. Check that the account has a Microsoft Teams license and may schedule meetings, then reconnect Microsoft Teams in Project Settings > Workspace > Video Calls. ({summary})",
                organizer.label
            );
        }
    }
    if summary
        .to_ascii_lowercase()
        .contains("application access policy")
    {
        return format!(
            "Microsoft Teams has no application access policy that lets this app create meetings for the organizer. In Teams PowerShell run: New-CsApplicationAccessPolicy -Identity OneUptime-Meetings -AppIds \"{}\" and then Grant-CsApplicationAccessPolicy -PolicyName OneUptime-Meetings -Identity \"{}\". It can take up to 30 minutes to apply. ({summary})",
            organizer.client_id.as_deref().unwrap_or_default(),
            organizer.label
        );
    }
    if resp.status == 401 || resp.status == 403 {
        return format!(
            "Microsoft Graph did not allow the app to create the meeting. Check that the app registration has the {MICROSOFT_TEAMS_MEETING_PERMISSION} application permission with admin consent granted. ({summary})"
        );
    }
    if resp.status == 404 {
        return format!(
            "Microsoft Graph found no user with the organizer object ID {}. Copy the Object ID of a licensed Teams user from the Entra admin center. ({summary})",
            organizer.label
        );
    }
    if resp.status == 429 {
        return format!(
            "Microsoft Graph is limiting requests from this app right now. Try again in a minute. ({summary})"
        );
    }
    format!(
        "Microsoft Teams could not create the meeting (HTTP {}): {summary}",
        resp.status
    )
}

pub(super) fn teams_recording_refusal(
    resp: &ProviderHttpResponse,
    organizer: &TeamsOrganizer,
    step: &str,
) -> VideoCallNotRecorded {
    let summary = summarize_error_body(resp);
    if resp.status == 401 || resp.status == 403 {
        let message = if organizer.is_sign_in {
            format!(
                "Microsoft did not let OneUptime's sign-in for {} {step}. Reconnect Microsoft Teams in Project Settings > Workspace > Video Calls while Record and transcribe incident calls is on, and allow OneUptime to use the account's calendar and read meeting transcripts. ({summary})",
                organizer.label
            )
        } else {
            format!(
                "Microsoft Graph did not let the app {step}. Check that the app registration has the {MICROSOFT_TEAMS_CALENDAR_PERMISSION} and {MICROSOFT_TEAMS_TRANSCRIPT_PERMISSION} application permissions with admin consent granted. ({summary})"
            )
        };
        return VideoCallNotRecorded {
            reason: VideoCallNotRecordedReason::PermissionMissing,
            message,
        };
    }
    VideoCallNotRecorded {
        reason: VideoCallNotRecordedReason::NotSupported,
        message: format!(
            "Microsoft Graph could not {step} (HTTP {}): {summary}",
            resp.status
        ),
    }
}

pub(super) async fn create_teams_online_meeting(
    client: &reqwest::Client,
    graph_origin: &str,
    access_token: &str,
    organizer: &TeamsOrganizer,
    lobby_bypass: Option<&str>,
    request: &VideoCallMeetingRequest,
    connection_name: Option<String>,
) -> Result<CreatedVideoCall, String> {
    let start_time = Utc::now();
    let end_time = start_time + MEETING_LENGTH;
    let body = json!({
        "subject": teams_subject(&request.title),
        "startDateTime": start_time.to_rfc3339_opts(SecondsFormat::Millis, true),
        "endDateTime": end_time.to_rfc3339_opts(SecondsFormat::Millis, true),
        "allowedPresenters": "everyone",
        "lobbyBypassSettings": teams_lobby_bypass_settings(lobby_bypass),
        "joinMeetingIdSettings": {
            "isPasscodeRequired": false,
        },
    });
    let url = format!("{graph_origin}/v1.0{}/onlineMeetings", organizer.path);
    let resp = send_provider_request(
        client
            .post(&url)
            .bearer_auth(access_token)
            .header("Accept", "application/json")
            .json(&body),
        "Microsoft Teams meeting request",
    )
    .await?;
    if !resp.ok {
        return Err(teams_meeting_error(&resp, organizer));
    }
    let payload = resp.json.as_ref();
    let join_url = payload
        .and_then(|o| o.get("joinWebUrl"))
        .and_then(Value::as_str)
        .filter(|u| is_teams_join_url(u))
        .ok_or_else(|| {
            "Microsoft Graph created the meeting but returned no join link for it.".to_owned()
        })?
        .to_owned();
    let ext_id = payload
        .and_then(|o| o.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Ok(CreatedVideoCall {
        provider: "MicrosoftTeams".to_owned(),
        join_url,
        external_meeting_id: ext_id,
        external_calendar_event_id: None,
        not_recorded: None,
        connection_name,
    })
}

pub(super) async fn delete_teams_calendar_event(
    client: &reqwest::Client,
    graph_origin: &str,
    access_token: &str,
    organizer: &TeamsOrganizer,
    event_id: &str,
) {
    let url = format!(
        "{graph_origin}/v1.0{}/events/{}",
        organizer.path,
        encode_uri_component(event_id)
    );
    let _ = client.delete(&url).bearer_auth(access_token).send().await;
}

pub(super) async fn find_teams_calendar_meeting_id(
    client: &reqwest::Client,
    graph_origin: &str,
    access_token: &str,
    organizer: &TeamsOrganizer,
    join_url: &str,
    lookup_delay: Duration,
) -> Result<String, VideoCallNotRecorded> {
    let escaped = join_url.replace('\'', "''");
    let filter = format!("JoinWebUrl eq '{escaped}'");
    let url = format!(
        "{graph_origin}/v1.0{}/onlineMeetings?$filter={}",
        organizer.path,
        encode_uri_component(&filter)
    );
    for attempt in 1..=MICROSOFT_TEAMS_MEETING_LOOKUP_ATTEMPTS {
        if attempt > 1 && !lookup_delay.is_zero() {
            tokio::time::sleep(lookup_delay.saturating_mul((attempt - 1) as u32)).await;
        }
        let resp = send_provider_request(
            client
                .get(&url)
                .bearer_auth(access_token)
                .header("Accept", "application/json"),
            "Microsoft Teams meeting lookup",
        )
        .await
        .map_err(|err| VideoCallNotRecorded {
            reason: VideoCallNotRecordedReason::NotSupported,
            message: format!(
                "Microsoft Graph did not answer while OneUptime put the meeting on the organizer's calendar: {err}"
            ),
        })?;
        if !resp.ok {
            return Err(teams_recording_refusal(
                &resp,
                organizer,
                "find the Teams meeting of the calendar event",
            ));
        }
        if let Some(meetings) = resp
            .json
            .as_ref()
            .and_then(|o| o.get("value"))
            .and_then(Value::as_array)
        {
            for meeting in meetings {
                if let Some(id) = meeting
                    .as_object()
                    .and_then(|o| o.get("id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    return Ok(id.to_owned());
                }
            }
        }
    }
    Err(VideoCallNotRecorded {
        reason: VideoCallNotRecordedReason::NotSupported,
        message:
            "Microsoft Graph did not find the Teams meeting of the calendar event it had just created."
                .to_owned(),
    })
}

pub(super) async fn set_teams_recorded_meeting_options(
    client: &reqwest::Client,
    graph_origin: &str,
    access_token: &str,
    organizer: &TeamsOrganizer,
    lobby_bypass: Option<&str>,
    meeting_id: &str,
) -> Result<(), VideoCallNotRecorded> {
    let url = format!(
        "{graph_origin}/v1.0{}/onlineMeetings/{}",
        organizer.path,
        encode_uri_component(meeting_id)
    );
    let options = json!({
        "allowedPresenters": "everyone",
        "lobbyBypassSettings": teams_lobby_bypass_settings(lobby_bypass),
        "allowRecording": true,
        "allowTranscription": true,
        "recordAutomatically": true,
    });
    let resp = send_provider_request(
        client
            .patch(&url)
            .bearer_auth(access_token)
            .header("Accept", "application/json")
            .json(&options),
        "Microsoft Teams meeting options request",
    )
    .await
    .map_err(|err| VideoCallNotRecorded {
        reason: VideoCallNotRecordedReason::NotSupported,
        message: format!(
            "Microsoft Graph did not answer while OneUptime put the meeting on the organizer's calendar: {err}"
        ),
    })?;
    if !resp.ok {
        return Err(teams_recording_refusal(
            &resp,
            organizer,
            "turn on recording and transcription for the meeting",
        ));
    }
    Ok(())
}

/// Creates a Microsoft Teams meeting on its organizer's calendar with recording and
/// transcription enabled (`MicrosoftTeamsMeetingClient.createCalendarMeeting`, `#14888`).
#[allow(clippy::too_many_arguments)]
pub(super) async fn create_teams_calendar_meeting(
    client: &reqwest::Client,
    graph_origin: &str,
    access_token: &str,
    organizer: &TeamsOrganizer,
    lobby_bypass: Option<&str>,
    request: &VideoCallMeetingRequest,
    lookup_delay: Duration,
    connection_name: Option<String>,
) -> Result<CreatedVideoCall, VideoCallNotRecorded> {
    let start_time = Utc::now();
    let end_time = start_time + MEETING_LENGTH;
    let to_graph_dt = |dt: DateTime<Utc>| dt.format("%Y-%m-%dT%H:%M:%S").to_string();
    let mut event = json!({
        "subject": teams_subject(&request.title),
        "start": {
            "dateTime": to_graph_dt(start_time),
            "timeZone": "UTC",
        },
        "end": {
            "dateTime": to_graph_dt(end_time),
            "timeZone": "UTC",
        },
        "isOnlineMeeting": true,
        "onlineMeetingProvider": "teamsForBusiness",
        "allowNewTimeProposals": false,
        "isReminderOn": false,
    });
    if let Some(desc) = request
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        event["body"] = json!({
            "contentType": "text",
            "content": desc,
        });
    }

    let url = format!("{graph_origin}/v1.0{}/events", organizer.path);
    let resp = send_provider_request(
        client
            .post(&url)
            .bearer_auth(access_token)
            .header("Accept", "application/json")
            .json(&event),
        "Microsoft Teams calendar event request",
    )
    .await
    .map_err(|err| VideoCallNotRecorded {
        reason: VideoCallNotRecordedReason::NotSupported,
        message: format!(
            "Microsoft Graph did not answer while OneUptime put the meeting on the organizer's calendar: {err}"
        ),
    })?;
    if !resp.ok {
        return Err(teams_recording_refusal(
            &resp,
            organizer,
            "put the meeting on the organizer's calendar",
        ));
    }
    let event_id = resp
        .json
        .as_ref()
        .and_then(|o| o.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| VideoCallNotRecorded {
            reason: VideoCallNotRecordedReason::NotSupported,
            message:
                "Microsoft Graph put the meeting on the organizer's calendar but returned no event for it."
                    .to_owned(),
        })?
        .to_owned();

    let join_url = resp
        .json
        .as_ref()
        .and_then(|o| o.get("onlineMeeting"))
        .and_then(Value::as_object)
        .and_then(|om| om.get("joinUrl"))
        .and_then(Value::as_str)
        .filter(|u| is_teams_join_url(u))
        .map(str::to_owned);

    let setup = async {
        let Some(join_url) = join_url else {
            return Err(VideoCallNotRecorded {
                reason: VideoCallNotRecordedReason::NotSupported,
                message: format!(
                    "The organizer's calendar did not make the event a Microsoft Teams meeting. Check that {} has a Microsoft Teams license and may schedule Teams meetings.",
                    organizer.label
                ),
            });
        };
        let meeting_id = find_teams_calendar_meeting_id(
            client,
            graph_origin,
            access_token,
            organizer,
            &join_url,
            lookup_delay,
        )
        .await?;
        set_teams_recorded_meeting_options(
            client,
            graph_origin,
            access_token,
            organizer,
            lobby_bypass,
            &meeting_id,
        )
        .await?;
        Ok((join_url, meeting_id))
    }
    .await;

    match setup {
        Ok((join_url, meeting_id)) => Ok(CreatedVideoCall {
            provider: "MicrosoftTeams".to_owned(),
            join_url,
            external_meeting_id: Some(meeting_id),
            external_calendar_event_id: Some(event_id),
            not_recorded: None,
            connection_name,
        }),
        Err(refusal) => {
            delete_teams_calendar_event(client, graph_origin, access_token, organizer, &event_id)
                .await;
            Err(refusal)
        }
    }
}
