use super::*;
use ou_runtime::job_places::WaitsOutside;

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
        config: parse_json_obj(row.get("config")),
    })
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
    let _ = client
        .delete(&url)
        .bearer_auth(access_token)
        .send()
        .outside()
        .await;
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
pub(super) struct TeamsCalendarMeetingParams<'a> {
    pub(super) graph_origin: &'a str,
    pub(super) access_token: &'a str,
    pub(super) organizer: &'a TeamsOrganizer,
    pub(super) lobby_bypass: Option<&'a str>,
    pub(super) request: &'a VideoCallMeetingRequest,
    pub(super) lookup_delay: Duration,
    pub(super) connection_name: Option<String>,
}

pub(super) async fn create_teams_calendar_meeting(
    client: &reqwest::Client,
    params: TeamsCalendarMeetingParams<'_>,
) -> Result<CreatedVideoCall, VideoCallNotRecorded> {
    let TeamsCalendarMeetingParams {
        graph_origin,
        access_token,
        organizer,
        lobby_bypass,
        request,
        lookup_delay,
        connection_name,
    } = params;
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

#[cfg(test)]
mod providers_unit_tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::routing::{any, delete, post};
    use axum::{Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    fn resp(status: u16, body: Value) -> ProviderHttpResponse {
        let body_text = body.to_string();
        let json = body.as_object().cloned();
        ProviderHttpResponse {
            status,
            ok: (200..300).contains(&status),
            body_text,
            json,
        }
    }

    #[tokio::test]
    async fn provider_error_formatters_and_teams_calendar_failure_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // google_token_error all branches
        let g1 = google_token_error(
            &resp(
                401,
                json!({ "error": "unauthorized_client", "error_description": "dwd" }),
            ),
            "alice@example.com",
            "hint",
        );
        assert!(g1.contains("act as alice@example.com"));
        let g2 = google_token_error(
            &resp(
                400,
                json!({ "error": "invalid_grant", "error_description": "Invalid JWT Signature" }),
            ),
            "alice@example.com",
            "hint",
        );
        assert!(g2.contains("deleted or disabled"));
        let g3 = google_token_error(
            &resp(
                400,
                json!({ "error": "invalid_grant", "error_description": "unknown user" }),
            ),
            "alice@example.com",
            "hint",
        );
        assert!(g3.contains("active user"));
        let g4 = google_token_error(
            &resp(502, json!({ "error": "server_error" })),
            "alice@example.com",
            "hint",
        );
        assert!(g4.contains("HTTP 502"));

        // teams_token_error missing tenant & generic
        let t1 = teams_token_error(&resp(
            400,
            json!({ "error_description": "AADSTS90002: Tenant not found" }),
        ));
        assert!(t1.contains("no tenant with this Directory"));
        let t2 = teams_token_error(&resp(500, json!({ "error_description": "boom" })));
        assert!(t2.contains("HTTP 500"));

        // zoom_meeting_error S2S missing scope & rejected token
        let z1 = zoom_meeting_error(
            &resp(
                400,
                json!({ "code": 4711, "message": "Invalid access token, does not contain scopes" }),
            ),
            "host@example.com",
            false,
        );
        assert!(z1.contains(ZOOM_MEETING_SCOPE));
        let z2 = zoom_meeting_error(
            &resp(
                401,
                json!({ "code": 124, "message": "Invalid access token" }),
            ),
            "host@example.com",
            false,
        );
        assert!(z2.contains("Server-to-Server OAuth"));

        // google_meeting_error SERVICE_DISABLED (sign-in & SA) + SA 403 delegation hint
        let gm1 = google_meeting_error(
            &resp(
                403,
                json!({ "error": { "status": "PERMISSION_DENIED", "message": "SERVICE_DISABLED" } }),
            ),
            "alice@example.com",
            true,
            None,
        );
        assert!(gm1.contains("server administrator"));
        let gm2 = google_meeting_error(
            &resp(
                403,
                json!({ "error": { "message": "API has not been used in project" } }),
            ),
            "alice@example.com",
            false,
            Some("delegate"),
        );
        assert!(gm2.contains("service account's Google Cloud project"));
        let gm3 = google_meeting_error(
            &resp(
                403,
                json!({ "error": { "code": 403, "message": "forbidden" } }),
            ),
            "alice@example.com",
            false,
            Some("enable DWD"),
        );
        assert!(gm3.contains("enable DWD"));

        // teams_subject empty fallback
        assert_eq!(teams_subject("   "), "Incident call");

        let organizer = TeamsOrganizer {
            path: "/me".to_owned(),
            label: "alice@example.com".to_owned(),
            is_sign_in: true,
            client_id: None,
        };
        let req = VideoCallMeetingRequest {
            title: "   ".to_owned(),
            description: Some("desc".to_owned()),
            record_and_transcribe: true,
        };
        let client = http_client()?;

        // Network errors on closed port
        assert!(find_teams_calendar_meeting_id(
            &client,
            "http://127.0.0.1:1",
            "tok",
            &organizer,
            "https://teams.microsoft.com/l/meetup-join/1",
            Duration::ZERO,
        )
        .await
        .is_err_and(|e| e.message.contains("did not answer")));
        assert!(set_teams_recorded_meeting_options(
            &client,
            "http://127.0.0.1:1",
            "tok",
            &organizer,
            Some("everyone"),
            "mtg-1",
        )
        .await
        .is_err_and(|e| e.message.contains("did not answer")));
        assert!(create_teams_calendar_meeting(
            &client,
            TeamsCalendarMeetingParams {
                graph_origin: "http://127.0.0.1:1",
                access_token: "tok",
                organizer: &organizer,
                lobby_bypass: None,
                request: &req,
                lookup_delay: Duration::ZERO,
                connection_name: None,
            },
        )
        .await
        .is_err_and(|e| e.message.contains("did not answer")));

        // Mock Graph server for missing joinWebUrl, lookup 403, calendar missing event id,
        // calendar missing onlineMeeting.joinUrl (triggers DELETE cleanup!)
        let mode = Arc::new(AtomicUsize::new(0));
        let deletes = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/v1.0/me/onlineMeetings",
                post(|| async { (StatusCode::OK, Json(json!({ "id": "m1" }))) }).get({
                    let mode = Arc::clone(&mode);
                    move || {
                        let mode = Arc::clone(&mode);
                        async move {
                            if mode.load(Ordering::SeqCst) == 0 {
                                (
                                    StatusCode::FORBIDDEN,
                                    Json(json!({ "error": { "message": "denied" } })),
                                )
                            } else {
                                (StatusCode::OK, Json(json!({ "value": [] })))
                            }
                        }
                    }
                }),
            )
            .route(
                "/v1.0/me/events",
                post({
                    let mode = Arc::clone(&mode);
                    move || {
                        let mode = Arc::clone(&mode);
                        async move {
                            match mode.load(Ordering::SeqCst) {
                                0 => (StatusCode::OK, Json(json!({ "subject": "no-id" }))),
                                _ => (
                                    StatusCode::OK,
                                    Json(json!({ "id": "ev-no-teams", "onlineMeeting": {} })),
                                ),
                            }
                        }
                    }
                }),
            )
            .route(
                "/v1.0/me/events/{id}",
                delete({
                    let deletes = Arc::clone(&deletes);
                    move || {
                        let deletes = Arc::clone(&deletes);
                        async move {
                            deletes.fetch_add(1, Ordering::SeqCst);
                            StatusCode::NO_CONTENT
                        }
                    }
                }),
            )
            .fallback(any(|| async { StatusCode::NOT_FOUND }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // Missing joinWebUrl on direct onlineMeeting
        assert!(
            create_teams_online_meeting(&client, &base, "tok", &organizer, None, &req, None,)
                .await
                .is_err_and(|e| e.contains("returned no join link"))
        );

        // Lookup HTTP 403 refusal
        mode.store(0, Ordering::SeqCst);
        assert!(find_teams_calendar_meeting_id(
            &client,
            &base,
            "tok",
            &organizer,
            "https://teams.microsoft.com/l/meetup-join/1",
            Duration::ZERO,
        )
        .await
        .is_err());

        // Calendar event returned without id
        assert!(create_teams_calendar_meeting(
            &client,
            TeamsCalendarMeetingParams {
                graph_origin: &base,
                access_token: "tok",
                organizer: &organizer,
                lobby_bypass: None,
                request: &req,
                lookup_delay: Duration::ZERO,
                connection_name: None,
            },
        )
        .await
        .is_err_and(|e| e.message.contains("returned no event")));

        // Calendar event returned without Teams onlineMeeting.joinUrl -> cleans up via DELETE!
        mode.store(1, Ordering::SeqCst);
        assert!(create_teams_calendar_meeting(
            &client,
            TeamsCalendarMeetingParams {
                graph_origin: &base,
                access_token: "tok",
                organizer: &organizer,
                lobby_bypass: None,
                request: &req,
                lookup_delay: Duration::ZERO,
                connection_name: None,
            },
        )
        .await
        .is_err_and(|e| e.message.contains("Microsoft Teams license")));
        assert_eq!(deletes.load(Ordering::SeqCst), 1);

        srv.abort();
        Ok(())
    }
}
