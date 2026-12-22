//! Live PostgreSQL + HTTP [`TranscriptProvider`] for incident video calls
//! (Zoom, Google Meet, Microsoft Teams).
//!
//! Reads the `"IncidentVideoCall"` row and its linked `"VideoCallConnection"`
//! credentials from PostgreSQL (decrypting `"secrets"` with key rotation) and
//! fetches transcripts from the call's configured video provider with SSRF
//! protection and bounded response sizes.

use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use ou_cache::redis_semaphore::Semaphore;
use ou_http_kit::ssrf::{PinnedDnsResolver, SsrfPolicy};
use ou_notifications::video_calls::{
    UnifiedVideoCallTokenStore, VideoCallProviderEndpoints, VideoCallTokenError,
};
use reqwest::StatusCode;
use serde_json::Value;
use sqlx::{PgPool, Row};
use url::Url;
use uuid::Uuid;

use crate::state::{
    DomainError, IncidentVideoCallRecord, ProviderTranscriptResult, TranscriptProvider,
    TRANSCRIPT_NOT_ASKED_MESSAGE, TRANSCRIPT_NOT_ASKED_REASON,
};

/// Timeout for outbound video-provider transcript API requests.
const TRANSCRIPT_FETCH_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum transcript payload size downloaded from an external provider: 4 MiB.
pub const MAX_PROVIDER_TRANSCRIPT_BYTES: usize = 4 * 1024 * 1024;

/// Default Zoom REST API v2 base URL.
const DEFAULT_ZOOM_API_BASE_URL: &str = "https://api.zoom.us/v2";

/// Default Microsoft Graph v1.0 base URL.
const DEFAULT_TEAMS_API_BASE_URL: &str = "https://graph.microsoft.com/v1.0";

/// Default Google Meet REST API base URL.
const DEFAULT_GOOGLE_MEET_API_BASE_URL: &str = "https://meet.googleapis.com";

/// Live [`TranscriptProvider`] backed by PostgreSQL (`"IncidentVideoCall"` and
/// `"VideoCallConnection"`) and SSRF-guarded HTTP calls to Zoom, Google Meet,
/// and Microsoft Teams.
#[derive(Clone)]
pub struct PgTranscriptProvider {
    pool: PgPool,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    endpoints: VideoCallProviderEndpoints,
    locks: Option<Semaphore>,
    zoom_api_base_url: String,
    zoom_api_base_overridden: bool,
    teams_api_base_url: String,
    google_meet_api_base_url: String,
    ssrf_policy: SsrfPolicy,
    http_client: reqwest::Client,
}

impl fmt::Debug for PgTranscriptProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgTranscriptProvider")
            .field("zoom_api_base_url", &self.zoom_api_base_url)
            .field("teams_api_base_url", &self.teams_api_base_url)
            .field("google_meet_api_base_url", &self.google_meet_api_base_url)
            .field("ssrf_policy", &self.ssrf_policy)
            .finish_non_exhaustive()
    }
}

impl PgTranscriptProvider {
    /// Creates a new live transcript provider over `pool` and the server's
    /// encryption secret(s) (used to decrypt `"VideoCallConnection"."secrets"`).
    pub fn new(
        pool: PgPool,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        let http_client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TRANSCRIPT_FETCH_TIMEOUT)
            .build()
            .unwrap_or_else(|_| {
                ou_http_kit::trusting_process_roots(reqwest::Client::builder())
                    .build()
                    .unwrap_or_default()
            });
        let endpoints = VideoCallProviderEndpoints::from_env();
        let zoom_api_base_url = endpoints
            .zoom_api_base_url
            .trim_end_matches('/')
            .to_string();
        let teams_api_base_url = format!(
            "{}/v1.0",
            endpoints.microsoft_graph_origin.trim_end_matches('/')
        );
        Self {
            pool,
            encryption_secret: encryption_secret.into(),
            previous_encryption_secret: previous_encryption_secret.filter(|s| !s.is_empty()),
            endpoints,
            locks: None,
            zoom_api_base_url: if zoom_api_base_url.is_empty() {
                DEFAULT_ZOOM_API_BASE_URL.to_string()
            } else {
                zoom_api_base_url
            },
            zoom_api_base_overridden: false,
            teams_api_base_url: if teams_api_base_url == "/v1.0" {
                DEFAULT_TEAMS_API_BASE_URL.to_string()
            } else {
                teams_api_base_url
            },
            google_meet_api_base_url: DEFAULT_GOOGLE_MEET_API_BASE_URL.to_string(),
            ssrf_policy: SsrfPolicy::default(),
            http_client,
        }
    }

    /// Overrides the OAuth / AppCredentials provider endpoints (for tests).
    pub fn with_endpoints(mut self, endpoints: VideoCallProviderEndpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    /// Wires a distributed Valkey [`Semaphore`] to serialize per-account OAuth token refreshes.
    pub fn with_locks(mut self, locks: Semaphore) -> Self {
        self.locks = Some(locks);
        self
    }

    /// Overrides the Zoom API base URL (for tests).
    pub fn with_zoom_base_url(mut self, url: impl Into<String>) -> Self {
        self.zoom_api_base_url = url.into().trim_end_matches('/').to_string();
        self.zoom_api_base_overridden = true;
        self
    }

    /// Overrides the Microsoft Teams Graph API base URL (for tests).
    pub fn with_teams_base_url(mut self, url: impl Into<String>) -> Self {
        self.teams_api_base_url = url.into().trim_end_matches('/').to_string();
        self
    }

    /// Overrides the Google Meet API base URL (for tests).
    pub fn with_google_meet_base_url(mut self, url: impl Into<String>) -> Self {
        self.google_meet_api_base_url = url.into().trim_end_matches('/').to_string();
        self
    }

    /// Overrides the SSRF policy used for provider HTTP requests (e.g. allowing
    /// loopback mock servers in tests).
    pub fn with_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.ssrf_policy = policy;
        self
    }

    fn decrypt_secrets(&self, stored: Option<String>) -> Option<Value> {
        let raw = stored?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let plain = if trimmed.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX) {
            ou_crypto::decrypt_with_rotation(
                trimmed,
                &self.encryption_secret,
                self.previous_encryption_secret.as_deref(),
            )
            .ok()?
        } else {
            trimmed.to_string()
        };
        serde_json::from_str::<Value>(&plain).ok()
    }

    async fn fetch_url_text(
        &self,
        raw_url: &str,
        bearer_token: &str,
        accept: &str,
    ) -> Result<(StatusCode, String), DomainError> {
        let resolved_ips = resolve_url_ips(raw_url)
            .await
            .map_err(DomainError::ServiceUnavailable)?;
        let validated = self
            .ssrf_policy
            .validate_url_and_ips(raw_url, &resolved_ips)
            .map_err(|err| {
                DomainError::BadData(format!("Video provider URL blocked by SSRF policy: {err}"))
            })?;

        let client = if let Some(url::Host::Domain(domain)) = validated.host() {
            ou_http_kit::trusting_process_roots(reqwest::Client::builder())
                .redirect(reqwest::redirect::Policy::none())
                .timeout(TRANSCRIPT_FETCH_TIMEOUT)
                .dns_resolver(Arc::new(PinnedDnsResolver::new(domain, resolved_ips)))
                .build()
                .map_err(|err| {
                    DomainError::ServiceUnavailable(format!(
                        "Could not build HTTP client for video provider: {err}"
                    ))
                })?
        } else {
            self.http_client.clone()
        };

        let mut resp = client
            .get(validated.as_str())
            .bearer_auth(bearer_token)
            .header(reqwest::header::ACCEPT, accept)
            .send()
            .await
            .map_err(|err| {
                DomainError::ServiceUnavailable(format!(
                    "Could not reach video call provider: {err}"
                ))
            })?;

        let status = resp.status();
        let mut buf = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|err| {
            DomainError::ServiceUnavailable(format!(
                "Could not read transcript response from video provider: {err}"
            ))
        })? {
            if buf.len().saturating_add(chunk.len()) > MAX_PROVIDER_TRANSCRIPT_BYTES {
                return Err(DomainError::BadData(
                    "Provider transcript exceeds maximum supported size.".to_string(),
                ));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok((status, String::from_utf8_lossy(&buf).into_owned()))
    }

    async fn fetch_zoom_transcript(
        &self,
        meeting_id: &str,
        access_token: &str,
        granted_scope: Option<&str>,
        api_base_url: Option<&str>,
    ) -> Result<ProviderTranscriptResult, DomainError> {
        if let Some(scope) = granted_scope {
            let trimmed = scope.trim();
            if !trimmed.is_empty() && !zoom_scope_grants_transcripts(trimmed) {
                return Ok(ProviderTranscriptResult::Unavailable {
                    reason: "PermissionMissing".to_string(),
                    message: "This Zoom connection does not grant cloud recording transcript permissions. Reconnect Zoom in Project Settings and try again.".to_string(),
                });
            }
        }
        let zoom_base = if self.zoom_api_base_overridden {
            self.zoom_api_base_url.as_str()
        } else {
            api_base_url
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.trim_end_matches('/'))
                .unwrap_or(self.zoom_api_base_url.as_str())
        };
        let encoded_meeting = encode_path_segment(meeting_id);
        let url = format!("{zoom_base}/meetings/{encoded_meeting}/recordings");
        let (status, body) = self
            .fetch_url_text(&url, access_token, "application/json")
            .await?;
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "PermissionMissing".to_string(),
                message: "Zoom refused access to this meeting's cloud recording transcript. Check your Zoom connection permissions.".to_string(),
            });
        }
        if status == StatusCode::NOT_FOUND {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "NotReady".to_string(),
                message: "No transcript is available from Zoom yet.".to_string(),
            });
        }
        if !status.is_success() {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "NotReady".to_string(),
                message: format!(
                    "Zoom returned HTTP {} while looking for a transcript.",
                    status.as_u16()
                ),
            });
        }

        let payload: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let download_url = payload
            .get("recording_files")
            .and_then(Value::as_array)
            .and_then(|files| {
                files.iter().find_map(|file| {
                    let rec_type = file
                        .get("recording_type")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let file_type = file
                        .get("file_type")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let is_transcript = rec_type.eq_ignore_ascii_case("audio_transcript")
                        || file_type.eq_ignore_ascii_case("TRANSCRIPT")
                        || file_type.eq_ignore_ascii_case("VTT");
                    if !is_transcript {
                        return None;
                    }
                    file.get("download_url")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|u| !u.is_empty())
                        .map(ToString::to_string)
                })
            });

        let Some(download_url) = download_url else {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "NotReady".to_string(),
                message: "No transcript is available from Zoom yet.".to_string(),
            });
        };

        let (dl_status, text) = self
            .fetch_url_text(&download_url, access_token, "text/vtt, text/plain;q=0.9")
            .await?;
        if dl_status == StatusCode::UNAUTHORIZED || dl_status == StatusCode::FORBIDDEN {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "PermissionMissing".to_string(),
                message: "Zoom refused permission to download this recording's transcript."
                    .to_string(),
            });
        }
        if !dl_status.is_success() || text.trim().is_empty() {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "NotReady".to_string(),
                message: "No transcript is available from Zoom yet.".to_string(),
            });
        }

        Ok(ProviderTranscriptResult::Found {
            text,
            format: "vtt".to_string(),
        })
    }

    async fn fetch_teams_transcript(
        &self,
        meeting_id: &str,
        access_token: &str,
        organizer_path: &str,
    ) -> Result<ProviderTranscriptResult, DomainError> {
        let encoded_meeting = encode_path_segment(meeting_id);
        let list_url = format!(
            "{}{organizer_path}/onlineMeetings/{encoded_meeting}/transcripts",
            self.teams_api_base_url
        );
        let (status, body) = self
            .fetch_url_text(&list_url, access_token, "application/json")
            .await?;
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "PermissionMissing".to_string(),
                message: "Microsoft Teams refused access to this meeting's transcript. Check OnlineMeetingTranscript.Read.All permission.".to_string(),
            });
        }
        if !status.is_success() {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "NotReady".to_string(),
                message: "No transcript is available from Microsoft Teams yet.".to_string(),
            });
        }

        let payload: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let transcript_id = payload
            .get("value")
            .and_then(Value::as_array)
            .and_then(|items| items.last())
            .and_then(|item| item.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());

        let Some(transcript_id) = transcript_id else {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "NotReady".to_string(),
                message: "No transcript is available from Microsoft Teams yet.".to_string(),
            });
        };

        let encoded_tid = encode_path_segment(transcript_id);
        let content_url = format!(
            "{}{organizer_path}/onlineMeetings/{encoded_meeting}/transcripts/{encoded_tid}/content?$format=text/vtt",
            self.teams_api_base_url
        );
        let (dl_status, text) = self
            .fetch_url_text(&content_url, access_token, "text/vtt, text/plain;q=0.9")
            .await?;
        if !dl_status.is_success() || text.trim().is_empty() {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "NotReady".to_string(),
                message: "No transcript is available from Microsoft Teams yet.".to_string(),
            });
        }

        Ok(ProviderTranscriptResult::Found {
            text,
            format: "vtt".to_string(),
        })
    }

    async fn fetch_google_meet_transcript(
        &self,
        meeting_id: &str,
        access_token: &str,
    ) -> Result<ProviderTranscriptResult, DomainError> {
        let encoded_meeting = encode_path_segment(meeting_id);
        let list_url = format!(
            "{}/v2/conferenceRecords/{encoded_meeting}/transcripts",
            self.google_meet_api_base_url
        );
        let (status, body) = self
            .fetch_url_text(&list_url, access_token, "application/json")
            .await?;
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "PermissionMissing".to_string(),
                message: "Google Meet refused access to this meeting's transcript. Check your Google Meet connection permissions.".to_string(),
            });
        }
        if !status.is_success() {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "NotReady".to_string(),
                message: "No transcript is available from Google Meet yet.".to_string(),
            });
        }

        let payload: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let transcript_name = payload
            .get("transcripts")
            .and_then(Value::as_array)
            .and_then(|items| items.last())
            .and_then(|item| item.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty());

        let Some(transcript_name) = transcript_name else {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "NotReady".to_string(),
                message: "No transcript is available from Google Meet yet.".to_string(),
            });
        };

        let entries_url = format!(
            "{}/v2/{}/entries",
            self.google_meet_api_base_url,
            transcript_name.trim_start_matches('/')
        );
        let (entries_status, entries_body) = self
            .fetch_url_text(&entries_url, access_token, "application/json")
            .await?;
        if !entries_status.is_success() {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "NotReady".to_string(),
                message: "No transcript is available from Google Meet yet.".to_string(),
            });
        }

        let entries_payload: Value = serde_json::from_str(&entries_body).unwrap_or(Value::Null);
        let lines: Vec<String> = entries_payload
            .get("transcriptEntries")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| {
                        let text = entry.get("text").and_then(Value::as_str)?.trim();
                        if text.is_empty() {
                            return None;
                        }
                        let speaker = entry
                            .get("participant")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        Some(match speaker {
                            Some(s) => format!("{s}: {text}"),
                            None => text.to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        if lines.is_empty() {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: "NotReady".to_string(),
                message: "No transcript is available from Google Meet yet.".to_string(),
            });
        }

        Ok(ProviderTranscriptResult::Found {
            text: lines.join("\n"),
            format: "text".to_string(),
        })
    }
}

#[async_trait]
impl TranscriptProvider for PgTranscriptProvider {
    async fn fetch_from_provider(
        &self,
        project_id: &str,
        call: &IncidentVideoCallRecord,
    ) -> Result<ProviderTranscriptResult, DomainError> {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let call_uuid = Uuid::parse_str(call.id.trim())
            .map_err(|_| DomainError::BadData("Invalid video call ID.".to_string()))?;

        let row = sqlx::query(
            r#"SELECT "videoCallConnectionId", "externalMeetingId", "transcript", "provider"
               FROM "IncidentVideoCall"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(call_uuid)
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| DomainError::Internal(format!("Database error: {err}")))?;

        let Some(row) = row else {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: TRANSCRIPT_NOT_ASKED_REASON.to_string(),
                message: TRANSCRIPT_NOT_ASKED_MESSAGE.to_string(),
            });
        };

        let existing_transcript: Option<String> = row.try_get("transcript").unwrap_or(None);
        if let Some(text) = existing_transcript.filter(|t| !t.trim().is_empty()) {
            return Ok(ProviderTranscriptResult::Found {
                text,
                format: "text".to_string(),
            });
        }

        let external_meeting_id: Option<String> = row
            .try_get::<Option<String>, _>("externalMeetingId")
            .unwrap_or(None)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let Some(meeting_id) = external_meeting_id else {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: TRANSCRIPT_NOT_ASKED_REASON.to_string(),
                message: TRANSCRIPT_NOT_ASKED_MESSAGE.to_string(),
            });
        };

        let connection_id: Option<Uuid> = row.try_get("videoCallConnectionId").unwrap_or(None);
        let provider_name: String = row
            .try_get::<String, _>("provider")
            .unwrap_or_else(|_| call.provider.clone());

        let resolved_conn_id: Option<Uuid> = if let Some(conn_id) = connection_id {
            Some(conn_id)
        } else {
            sqlx::query_scalar::<_, Uuid>(
                r#"SELECT "_id"
                   FROM "VideoCallConnection"
                   WHERE "projectId" = $1 AND LOWER("provider") = LOWER($2) AND "deletedAt" IS NULL
                   ORDER BY "updatedAt" DESC, "_id" ASC
                   LIMIT 1"#,
            )
            .bind(project_uuid)
            .bind(&provider_name)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| DomainError::Internal(format!("Database error: {err}")))?
        };

        let Some(resolved_conn_id) = resolved_conn_id else {
            return Ok(ProviderTranscriptResult::Unavailable {
                reason: TRANSCRIPT_NOT_ASKED_REASON.to_string(),
                message: TRANSCRIPT_NOT_ASKED_MESSAGE.to_string(),
            });
        };

        let mut token_store = UnifiedVideoCallTokenStore::new(
            self.endpoints.clone(),
            self.encryption_secret.clone(),
            self.previous_encryption_secret.clone(),
        )
        .with_ssrf_policy(self.ssrf_policy.clone());
        if let Some(ref sem) = self.locks {
            token_store = token_store.with_locks(sem.clone());
        }

        let (token, granted_scope, zoom_api_base_url, organizer_path) = match token_store
            .get_access_token(&self.pool, resolved_conn_id, Some(project_uuid), Utc::now())
            .await
        {
            Ok(resolved) => {
                let organizer_path = if !resolved.auth_method.eq_ignore_ascii_case("OAuth") {
                    match resolved
                        .organizer_user_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        Some(uid) => format!("/users/{}", encode_path_segment(uid)),
                        None => "/me".to_string(),
                    }
                } else {
                    "/me".to_string()
                };
                (
                    resolved.access_token,
                    resolved.granted_scope,
                    resolved.api_base_url,
                    organizer_path,
                )
            }
            Err(VideoCallTokenError::NotFound(_)) => {
                return Ok(ProviderTranscriptResult::Unavailable {
                    reason: TRANSCRIPT_NOT_ASKED_REASON.to_string(),
                    message: TRANSCRIPT_NOT_ASKED_MESSAGE.to_string(),
                });
            }
            Err(VideoCallTokenError::MissingCredential(msg)) => {
                // Legacy static-token compatibility for non-OAuth fixtures that store only
                // `secrets.accessToken` without AppCredentials fields.
                let fallback_row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                    r#"SELECT "authMethod", "secrets"
                       FROM "VideoCallConnection"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                       LIMIT 1"#,
                )
                .bind(resolved_conn_id)
                .bind(project_uuid)
                .fetch_optional(&self.pool)
                .await
                .map_err(|err| DomainError::Internal(format!("Database error: {err}")))?;
                let (auth_method, stored_secrets) = fallback_row.unwrap_or((None, None));
                let is_oauth = auth_method
                    .as_deref()
                    .is_some_and(|m| m.eq_ignore_ascii_case("OAuth"));
                let decrypted = self.decrypt_secrets(stored_secrets);
                let legacy_token = (!is_oauth)
                    .then(|| {
                        decrypted.as_ref().and_then(|v| {
                            v.get("accessToken")
                                .or_else(|| v.get("access_token"))
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                        })
                    })
                    .flatten();
                let Some(tok) = legacy_token else {
                    return Ok(ProviderTranscriptResult::Unavailable {
                        reason: "PermissionMissing".to_string(),
                        message: msg,
                    });
                };
                let scope = decrypted.as_ref().and_then(|v| {
                    v.get("grantedScope")
                        .or_else(|| v.get("scope"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                });
                (tok, scope, None, "/me".to_string())
            }
            Err(err) if err.is_permanent_refusal() => {
                return Ok(ProviderTranscriptResult::Unavailable {
                    reason: "PermissionMissing".to_string(),
                    message: err.to_meeting_string(),
                });
            }
            Err(err) => {
                return Err(DomainError::ServiceUnavailable(err.to_meeting_string()));
            }
        };

        let normalized_provider = provider_name
            .trim()
            .to_ascii_lowercase()
            .replace([' ', '-', '_'], "");
        match normalized_provider.as_str() {
            "zoom" => {
                self.fetch_zoom_transcript(
                    &meeting_id,
                    &token,
                    granted_scope.as_deref(),
                    zoom_api_base_url.as_deref(),
                )
                .await
            }
            "microsoftteams" | "teams" => {
                self.fetch_teams_transcript(&meeting_id, &token, &organizer_path)
                    .await
            }
            "googlemeet" | "meet" => self.fetch_google_meet_transcript(&meeting_id, &token).await,
            _ => Ok(ProviderTranscriptResult::Unavailable {
                reason: TRANSCRIPT_NOT_ASKED_REASON.to_string(),
                message: TRANSCRIPT_NOT_ASKED_MESSAGE.to_string(),
            }),
        }
    }
}

fn zoom_scope_grants_transcripts(scope: &str) -> bool {
    scope.split_whitespace().any(|token| {
        token.eq_ignore_ascii_case("cloud_recording:read:list_recording_files")
            || token.eq_ignore_ascii_case("recording:read")
            || token.eq_ignore_ascii_case("recording:read:admin")
    })
}

fn encode_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

async fn resolve_url_ips(raw_url: &str) -> Result<Vec<IpAddr>, String> {
    let parsed = Url::parse(raw_url).map_err(|err| format!("Invalid URL: {err}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL has no host.".to_string())?;
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| "URL has no port.".to_string())?;
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    let addrs = tokio::net::lookup_host((host, port))
        .await
        .map_err(|err| format!("DNS resolution failed for {host}: {err}"))?;
    let ips: Vec<IpAddr> = addrs.map(|sa| sa.ip()).collect();
    if ips.is_empty() {
        return Err(format!("DNS returned no addresses for {host}."));
    }
    Ok(ips)
}
