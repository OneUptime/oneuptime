//! A call's transcript, asked of the provider that held it (Node's
//! `Server/Utils/VideoCall/Transcripts/*TranscriptClient.ts` and `VideoCallHttpClient.ts`):
//! Zoom's recordings and meeting transcripts, Google Meet's conference records, and Microsoft
//! Teams' online meetings.
//!
//! An answer is the transcript, or why there is none ([`UnavailableReason`]). A provider that
//! does not answer, or is limiting requests, says neither ([`NoAnswer`]): it is asked again.

use std::collections::HashMap;
use std::fmt;
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::StatusCode;
use serde_json::{Map, Value};
use url::Url;

use super::text::{self, Remark, TranscriptFormat, MAX_TRANSCRIPT_INPUT_CHARACTERS};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_ERROR_SUMMARY_LENGTH: usize = 300;
/// The most bytes read of one answer: a transcript at its longest, in a script of three bytes a
/// character.
const MAX_ANSWER_BYTES: usize = 3 * MAX_TRANSCRIPT_INPUT_CHARACTERS;

/// Why a call has no transcript to read (`VideoCallTranscriptUnavailableReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnavailableReason {
    /// The provider is still preparing it.
    NotReady,
    /// Nothing was transcribed.
    NotTranscribed,
    /// Nobody met.
    NoMeeting,
    /// The provider keeps it no longer.
    Expired,
    /// The connection may not read transcripts.
    PermissionMissing,
    /// The connection does not work any more.
    ConnectionProblem,
    /// The provider cannot be asked about this call.
    NotSupported,
}

impl UnavailableReason {
    /// As `transcriptFetchReason` keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotReady => "NotReady",
            Self::NotTranscribed => "NotTranscribed",
            Self::NoMeeting => "NoMeeting",
            Self::Expired => "Expired",
            Self::PermissionMissing => "PermissionMissing",
            Self::ConnectionProblem => "ConnectionProblem",
            Self::NotSupported => "NotSupported",
        }
    }

    /// Whether asking again cannot change it (`FINAL_CALL_TRANSCRIPT_FETCH_REASONS`).
    pub fn is_final(self) -> bool {
        matches!(
            self,
            Self::PermissionMissing | Self::ConnectionProblem | Self::Expired | Self::NotSupported
        )
    }
}

/// A provider's answer.
#[derive(Debug, Clone, PartialEq)]
pub enum TranscriptRead {
    /// The transcript.
    Found {
        /// Its remarks, as the provider has them.
        lines: Vec<Remark>,
        /// What they were read from.
        format: TranscriptFormat,
    },
    /// There is none to read.
    Unavailable {
        /// Why.
        reason: UnavailableReason,
        /// Why, and what to do, for whoever asked.
        message: String,
    },
}

fn unavailable(reason: UnavailableReason, message: impl Into<String>) -> TranscriptRead {
    TranscriptRead::Unavailable {
        reason,
        message: message.into(),
    }
}

/// The provider did not answer, or is limiting requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoAnswer(pub String);

/// Either ends a reading early: a refusal, or no answer.
enum Stop {
    Answer(TranscriptRead),
    NoAnswer(NoAnswer),
}

impl From<NoAnswer> for Stop {
    fn from(error: NoAnswer) -> Self {
        Self::NoAnswer(error)
    }
}

fn settled(read: Result<TranscriptRead, Stop>) -> Result<TranscriptRead, NoAnswer> {
    match read {
        Ok(read) | Err(Stop::Answer(read)) => Ok(read),
        Err(Stop::NoAnswer(error)) => Err(error),
    }
}

/// Who asks: the sign-in or the app of the connection that started the call.
#[derive(Clone, Default)]
pub struct Asker {
    /// Its access token.
    pub access_token: String,
    /// Where Zoom takes this account's requests, when its sign-in said.
    pub api_base_url: Option<String>,
    /// Whether it is a person's sign-in, rather than the project's own app.
    pub is_sign_in: bool,
    /// What the sign-in was allowed, when it said.
    pub granted_scope: Option<String>,
    /// Who signed in.
    pub connected_account: Option<String>,
    /// The Microsoft Teams user an app of the project's own starts meetings as.
    pub organizer_user_id: String,
}

impl fmt::Debug for Asker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Asker")
            .field("access_token", &"[REDACTED]")
            .field("api_base_url", &self.api_base_url)
            .field("is_sign_in", &self.is_sign_in)
            .field("granted_scope", &self.granted_scope)
            .field("connected_account", &self.connected_account)
            .field("organizer_user_id", &self.organizer_user_id)
            .finish()
    }
}

/// The providers' clients.
#[derive(Debug, Clone)]
pub struct TranscriptProviders {
    http: reqwest::Client,
    zoom_api: String,
    google_meet_api: String,
    microsoft_graph: String,
    /// Where a test's Zoom serves its files; elsewhere only Zoom's own hosts do.
    zoom_files: Option<String>,
}

struct Answer {
    status: StatusCode,
    body: String,
    json: Map<String, Value>,
}

impl TranscriptProviders {
    /// The providers themselves; Microsoft Graph at `microsoft_graph` (its cloud's origin).
    pub fn new(microsoft_graph: &str) -> Self {
        let http = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .timeout(REQUEST_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self {
            http,
            zoom_api: "https://api.zoom.us/v2".to_string(),
            google_meet_api: "https://meet.googleapis.com/v2".to_string(),
            microsoft_graph: format!("{}/v1.0", microsoft_graph.trim_end_matches('/')),
            zoom_files: None,
        }
    }

    /// Every provider at `origin`, for tests.
    #[cfg(any(test, feature = "testing"))]
    pub fn at(origin: &str) -> Self {
        Self {
            zoom_api: format!("{origin}/zoom/v2"),
            google_meet_api: format!("{origin}/meet/v2"),
            microsoft_graph: format!("{origin}/graph/v1.0"),
            zoom_files: Some(origin.to_string()),
            ..Self::new(origin)
        }
    }

    async fn get(
        &self,
        url: &str,
        token: &str,
        accept: &str,
        step: &str,
    ) -> Result<Answer, NoAnswer> {
        // The address is left out of what went wrong: a download's may hold a token.
        let failed = |error: reqwest::Error| {
            NoAnswer(if error.is_timeout() {
                let seconds = REQUEST_TIMEOUT.as_secs();
                format!("{step} timed out after {seconds} seconds with no response.")
            } else {
                format!("{step} failed: {}", error.without_url())
            })
        };
        let mut response = self
            .http
            .get(url)
            .bearer_auth(token)
            .header(reqwest::header::ACCEPT, accept)
            .send()
            .await
            .map_err(failed)?;
        let status = response.status();
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            body.extend_from_slice(&chunk);
            // One byte over says it is too long, and the rest is not read.
            if body.len() > MAX_ANSWER_BYTES {
                body.truncate(MAX_ANSWER_BYTES + 1);
                break;
            }
        }
        let body = String::from_utf8_lossy(&body).into_owned();
        let json = match serde_json::from_str(&body) {
            Ok(Value::Object(json)) => json,
            _ => Map::new(),
        };
        Ok(Answer { status, body, json })
    }

    /// Zoom's transcript of the meeting `meeting_id`, from its cloud recording or from AI
    /// Companion's meeting summary (`ZoomTranscriptClient`).
    pub async fn read_zoom(
        &self,
        asker: &Asker,
        meeting_id: &str,
    ) -> Result<TranscriptRead, NoAnswer> {
        let meeting_id = meeting_id.trim();
        if meeting_id.is_empty() {
            return Ok(unavailable(
                UnavailableReason::NotSupported,
                "OneUptime has no Zoom meeting number for this call, so it cannot ask Zoom for its transcript. Add the transcript yourself.",
            ));
        }
        let may_not_read = asker.is_sign_in
            && asker
                .granted_scope
                .as_deref()
                .is_some_and(|scope| !scope.is_empty() && !zoom_grants_transcripts(scope));
        if may_not_read {
            return Ok(unavailable(
                UnavailableReason::PermissionMissing,
                zoom_missing_scope_message(asker.is_sign_in),
            ));
        }
        let api = match asker.api_base_url.as_deref() {
            Some(base) if self.zoom_files.is_none() => zoom_api_base_url(base),
            _ => self.zoom_api.clone(),
        };
        let meeting = format!("{api}/meetings/{}", encode(meeting_id));
        settled(self.read_zoom_meeting(asker, &meeting).await)
    }

    async fn read_zoom_meeting(
        &self,
        asker: &Asker,
        meeting: &str,
    ) -> Result<TranscriptRead, Stop> {
        let recording = self.look_in_zoom_recording(asker, meeting).await?;
        if let ZoomLook::Found(lines) = recording {
            return Ok(zoom_found(lines));
        }
        let summary = self.look_in_zoom_transcript(asker, meeting).await?;
        if let ZoomLook::Found(lines) = summary {
            return Ok(zoom_found(lines));
        }
        let looks = [recording, summary];
        Ok(if looks.contains(&ZoomLook::NotReady) {
            unavailable(
                UnavailableReason::NotReady,
                "Zoom is still preparing this meeting's transcript. It is usually ready within twice the length of the call. Try again later.",
            )
        } else if looks.contains(&ZoomLook::MissingScope) {
            unavailable(
                UnavailableReason::PermissionMissing,
                zoom_missing_scope_message(asker.is_sign_in),
            )
        } else if looks.contains(&ZoomLook::Deleted) {
            unavailable(
                UnavailableReason::Expired,
                "Zoom deleted this meeting's transcript or moved it to the trash. Restore it in Zoom, or add the transcript yourself.",
            )
        } else {
            unavailable(
                UnavailableReason::NotTranscribed,
                "Zoom has no transcript of this meeting. Zoom keeps one when the meeting is recorded to the cloud with Audio transcript on, or when AI Companion's meeting summary is on. You can add the transcript yourself.",
            )
        })
    }

    async fn look_in_zoom_recording(&self, asker: &Asker, meeting: &str) -> Result<ZoomLook, Stop> {
        let answer = self
            .get(
                &format!("{meeting}/recordings"),
                &asker.access_token,
                "application/json",
                "Zoom recording request",
            )
            .await?;
        if !answer.status.is_success() {
            return zoom_refusal(&answer, asker);
        }
        let files: Vec<&Value> = answer
            .json
            .get("recording_files")
            .and_then(Value::as_array)
            .map(|files| files.iter().filter(|file| file.is_object()).collect())
            .unwrap_or_default();
        for file_type in ["TRANSCRIPT", "CC"] {
            let Some(file) = files.iter().find(|file| file["file_type"] == file_type) else {
                continue;
            };
            let status = file["status"].as_str().unwrap_or_default();
            if !status.is_empty() && status != "completed" {
                return Ok(ZoomLook::NotReady);
            }
            if let Some(url) = non_empty(file.get("download_url")) {
                return self.download_from_zoom(asker, url).await;
            }
        }
        let is_processing = files.iter().any(|file| file["status"] == "processing");
        Ok(if is_processing {
            ZoomLook::NotReady
        } else {
            ZoomLook::Nothing
        })
    }

    async fn look_in_zoom_transcript(
        &self,
        asker: &Asker,
        meeting: &str,
    ) -> Result<ZoomLook, Stop> {
        let answer = self
            .get(
                &format!("{meeting}/transcript"),
                &asker.access_token,
                "application/json",
                "Zoom transcript request",
            )
            .await?;
        if !answer.status.is_success() {
            return zoom_refusal(&answer, asker);
        }
        if answer.json.get("can_download") == Some(&Value::Bool(true)) {
            if let Some(url) = non_empty(answer.json.get("download_url")) {
                return self.download_from_zoom(asker, url).await;
            }
        }
        Ok(
            match non_empty(answer.json.get("download_restriction_reason")) {
                Some("NOT_READY") => ZoomLook::NotReady,
                Some("DELETED_OR_TRASHED") => ZoomLook::Deleted,
                _ => ZoomLook::Nothing,
            },
        )
    }

    async fn download_from_zoom(&self, asker: &Asker, url: &str) -> Result<ZoomLook, Stop> {
        let is_zooms = match &self.zoom_files {
            Some(origin) => url.starts_with(origin.as_str()),
            None => is_zoom_url(url),
        };
        if !is_zooms {
            return Err(NoAnswer(
                "Zoom answered with a transcript link that is not on a Zoom host, so OneUptime did not download it.".to_string(),
            )
            .into());
        }
        let answer = self
            .get(
                url,
                &asker.access_token,
                "text/vtt, text/plain, */*",
                "Zoom transcript download",
            )
            .await?;
        if !answer.status.is_success() {
            return zoom_refusal(&answer, asker);
        }
        if text::utf16_len(&answer.body) > MAX_TRANSCRIPT_INPUT_CHARACTERS {
            return Err(Stop::Answer(unavailable(
                UnavailableReason::ConnectionProblem,
                "This meeting's transcript is too long to add: more than about eight hours of talk. Download it from Zoom and add the part of the call about the incident.",
            )));
        }
        let lines = text::parse(&answer.body);
        Ok(if lines.is_empty() {
            ZoomLook::Nothing
        } else {
            ZoomLook::Found(lines)
        })
    }

    /// Google Meet's transcripts of every time people met in the space `space_name`
    /// (`GoogleMeetTranscriptClient`).
    pub async fn read_google_meet(
        &self,
        asker: &Asker,
        space_name: &str,
        now: DateTime<Utc>,
    ) -> Result<TranscriptRead, NoAnswer> {
        let space_name = space_name.trim();
        let is_space = space_name.strip_prefix("spaces/").is_some_and(|id| {
            (1..=128).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        });
        if !is_space {
            return Ok(unavailable(
                UnavailableReason::NotSupported,
                "OneUptime has no Google Meet space for this call, so it cannot ask Google for its transcript. Add the transcript yourself.",
            ));
        }
        settled(self.read_meet_space(asker, space_name, now).await)
    }

    async fn read_meet_space(
        &self,
        asker: &Asker,
        space_name: &str,
        now: DateTime<Utc>,
    ) -> Result<TranscriptRead, Stop> {
        let mut conferences: Vec<Conference> = self
            .list_meet(
                asker,
                MeetList {
                    path: "conferenceRecords",
                    page_size: 100,
                    key: "conferenceRecords",
                    step: "Google Meet conferences request",
                    filter: Some(format!("space.name = \"{space_name}\"")),
                    max_items: usize::MAX,
                },
                |record| {
                    let name = non_empty(record.get("name"))?;
                    name.starts_with("conferenceRecords/").then(|| Conference {
                        name: name.to_string(),
                        started_at: time_of(record.get("startTime")),
                        ended_at: time_of(record.get("endTime")),
                    })
                },
            )
            .await?;
        conferences.sort_by_key(|conference| conference.started_at);
        let Some(first) = conferences.first() else {
            return Ok(unavailable(
                UnavailableReason::NoMeeting,
                "Nobody has met in this Google Meet yet, or the call ended moments ago. Try again after the call.",
            ));
        };
        let first_start = first.started_at;
        let mut lines: Vec<Remark> = Vec::new();
        let mut transcripts_found = 0;
        let mut is_still_transcribing = false;
        for conference in &conferences {
            let transcripts: Vec<(String, String)> = self
                .list_meet(
                    asker,
                    MeetList {
                        path: &format!("{}/transcripts", conference.name),
                        page_size: 100,
                        key: "transcripts",
                        step: "Google Meet transcripts request",
                        filter: None,
                        max_items: usize::MAX,
                    },
                    |record| {
                        let state = non_empty(record.get("state")).unwrap_or_default();
                        Some((
                            non_empty(record.get("name"))?.to_string(),
                            state.to_string(),
                        ))
                    },
                )
                .await?;
            transcripts_found += transcripts.len();
            is_still_transcribing |= transcripts.iter().any(|(_, state)| state == "STARTED");
            let finished: Vec<&str> = transcripts
                .iter()
                .filter(|(_, state)| state == "ENDED" || state == "FILE_GENERATED")
                .map(|(name, _)| name.as_str())
                .collect();
            if finished.is_empty() {
                continue;
            }
            let names = self.meet_participants(asker, conference).await?;
            for transcript in finished {
                let room = text::MAX_TRANSCRIPT_LINES - lines.len();
                let entries = self
                    .list_meet(
                        asker,
                        MeetList {
                            path: &format!("{transcript}/entries"),
                            page_size: 100,
                            key: "transcriptEntries",
                            step: "Google Meet transcript entries request",
                            filter: None,
                            max_items: room,
                        },
                        |entry| meet_entry(entry, &names, first_start),
                    )
                    .await?;
                lines.extend(entries);
                if lines.len() >= text::MAX_TRANSCRIPT_LINES {
                    break;
                }
            }
        }
        if !lines.is_empty() {
            let offset = |line: &Remark| line.offset_in_seconds.unwrap_or_default();
            lines.sort_by(|left, right| offset(left).total_cmp(&offset(right)));
            return Ok(TranscriptRead::Found {
                lines,
                format: TranscriptFormat::Text,
            });
        }
        if is_still_transcribing {
            return Ok(unavailable(
                UnavailableReason::NotReady,
                "Transcription is still running in this Google Meet call. Get the transcript after the call ends.",
            ));
        }
        if transcripts_found == 0 {
            return Ok(unavailable(
                UnavailableReason::NotTranscribed,
                "Nobody turned on transcription in this Google Meet call. Turn on Transcripts in the call (Activities > Transcripts), or ask your Google Workspace admin to transcribe meetings by default. You can add the transcript yourself.",
            ));
        }
        let last_end = conferences.iter().filter_map(|c| c.ended_at).max();
        if last_end.is_some_and(|ended| now - ended > chrono::Duration::days(30)) {
            return Ok(unavailable(
                UnavailableReason::Expired,
                "Google keeps a call's transcript for apps to read for 30 days after it ends, and this call ended longer ago. The transcript document is still in the organizer's Google Drive: you can add it yourself.",
            ));
        }
        Ok(unavailable(
            UnavailableReason::NotReady,
            "Google is still preparing this call's transcript. Try again in a few minutes.",
        ))
    }

    async fn meet_participants(
        &self,
        asker: &Asker,
        conference: &Conference,
    ) -> Result<HashMap<String, String>, Stop> {
        let participants = self
            .list_meet(
                asker,
                MeetList {
                    path: &format!("{}/participants", conference.name),
                    page_size: 250,
                    key: "participants",
                    step: "Google Meet participants request",
                    filter: None,
                    max_items: usize::MAX,
                },
                |participant| {
                    let name = non_empty(participant.get("name"))?;
                    let shown = ["signedinUser", "anonymousUser", "phoneUser"]
                        .iter()
                        .filter_map(|kind| participant.get(*kind)?.get("displayName")?.as_str())
                        .map(str::trim)
                        .find(|shown| !shown.is_empty())?;
                    Some((name.to_string(), shown.to_string()))
                },
            )
            .await?;
        Ok(participants.into_iter().collect())
    }

    async fn list_meet<T>(
        &self,
        asker: &Asker,
        list: MeetList<'_>,
        read: impl Fn(&Map<String, Value>) -> Option<T>,
    ) -> Result<Vec<T>, Stop> {
        const MAX_PAGES: usize = 50;
        let mut items = Vec::new();
        let mut page_token = String::new();
        for _ in 0..MAX_PAGES {
            // The query is written before the request is awaited: its writer is not `Send`.
            let query = {
                let mut query = url::form_urlencoded::Serializer::new(String::new());
                query.append_pair("pageSize", &list.page_size.to_string());
                if let Some(filter) = &list.filter {
                    query.append_pair("filter", filter);
                }
                if !page_token.is_empty() {
                    query.append_pair("pageToken", &page_token);
                }
                query.finish()
            };
            let url = format!("{}/{}?{query}", self.google_meet_api, list.path);
            let answer = self
                .get(&url, &asker.access_token, "application/json", list.step)
                .await?;
            if !answer.status.is_success() {
                return Err(meet_refusal(&answer, asker));
            }
            let found = answer.json.get(list.key).and_then(Value::as_array);
            for item in found.into_iter().flatten().filter_map(Value::as_object) {
                items.extend(read(item));
                if items.len() >= list.max_items {
                    return Ok(items);
                }
            }
            match non_empty(answer.json.get("nextPageToken")) {
                Some(next) => page_token = next.to_string(),
                None => break,
            }
        }
        Ok(items)
    }

    /// Microsoft Teams' transcripts of the online meeting `meeting_id`, in the order they were
    /// made (`MicrosoftTeamsTranscriptClient`).
    pub async fn read_microsoft_teams(
        &self,
        asker: &Asker,
        meeting_id: &str,
        started_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<TranscriptRead, NoAnswer> {
        let meeting_id = meeting_id.trim();
        if meeting_id.is_empty() {
            return Ok(unavailable(
                UnavailableReason::NotSupported,
                "OneUptime has no Microsoft Teams meeting for this call, so it cannot ask Microsoft for its transcript. Add the transcript yourself.",
            ));
        }
        let may_not_read = asker.is_sign_in
            && asker
                .granted_scope
                .as_deref()
                .is_some_and(|scope| !scope.is_empty() && !teams_grants_transcripts(scope));
        if may_not_read {
            return Ok(unavailable(
                UnavailableReason::PermissionMissing,
                teams_missing_permission_message(asker),
            ));
        }
        let organizer = if asker.is_sign_in {
            "/me".to_string()
        } else {
            format!("/users/{}", encode(asker.organizer_user_id.trim()))
        };
        let meeting = format!(
            "{}{organizer}/onlineMeetings/{}",
            self.microsoft_graph,
            encode(meeting_id)
        );
        let age = started_at.map(|started| now - started);
        settled(self.read_teams_meeting(asker, &meeting, age).await)
    }

    async fn read_teams_meeting(
        &self,
        asker: &Asker,
        meeting: &str,
        age: Option<chrono::Duration>,
    ) -> Result<TranscriptRead, Stop> {
        const MAX_TRANSCRIPTS: usize = 50;
        let mut transcripts = self.list_teams_transcripts(asker, meeting, age).await?;
        transcripts.sort_by_key(|(_, created_at)| *created_at);
        transcripts.truncate(MAX_TRANSCRIPTS);
        let Some((_, first_start)) = transcripts.first().cloned() else {
            return Ok(unavailable(
                UnavailableReason::NotTranscribed,
                "Microsoft Teams has no transcript of this meeting yet. Teams has one ready a few minutes after a transcribed meeting ends. Try again later, or add the transcript yourself.",
            ));
        };
        let mut lines = Vec::new();
        let mut characters = 0;
        for (id, created_at) in transcripts {
            let url = format!("{meeting}/transcripts/{}/content", encode(&id));
            let content = self.read_teams_content(asker, &url, age).await?;
            characters += text::utf16_len(&content);
            if characters > MAX_TRANSCRIPT_INPUT_CHARACTERS {
                return Err(Stop::Answer(unavailable(
                    UnavailableReason::ConnectionProblem,
                    "This meeting's transcript is too long to add: more than about eight hours of talk. Download it from Teams and add the part of the call about the incident.",
                )));
            }
            // Each transcript's times start again from its own beginning.
            let shift = match (first_start, created_at) {
                (Some(first), Some(created)) => seconds_between(first, created),
                _ => 0.0,
            };
            for mut line in text::parse(&clamp_negative_cue_times(&content)) {
                line.offset_in_seconds = line.offset_in_seconds.map(|offset| offset + shift);
                lines.push(line);
            }
        }
        Ok(if lines.is_empty() {
            unavailable(
                UnavailableReason::NotTranscribed,
                "This meeting's transcript in Microsoft Teams has no words in it. Add the transcript yourself.",
            )
        } else {
            TranscriptRead::Found {
                lines,
                format: TranscriptFormat::WebVtt,
            }
        })
    }

    async fn list_teams_transcripts(
        &self,
        asker: &Asker,
        meeting: &str,
        age: Option<chrono::Duration>,
    ) -> Result<Vec<(String, Option<DateTime<Utc>>)>, Stop> {
        const MAX_PAGES: usize = 20;
        let mut transcripts = Vec::new();
        let mut url = format!("{meeting}/transcripts");
        for _ in 0..MAX_PAGES {
            let answer = self
                .get(
                    &url,
                    &asker.access_token,
                    "application/json",
                    "Microsoft Teams transcripts request",
                )
                .await?;
            if !answer.status.is_success() {
                return Err(teams_refusal(&answer, asker, age));
            }
            let found = answer.json.get("value").and_then(Value::as_array);
            transcripts.extend(found.into_iter().flatten().filter_map(|transcript| {
                let id = non_empty(transcript.get("id"))?.to_string();
                Some((id, time_of(transcript.get("createdDateTime"))))
            }));
            // Only Microsoft Graph is ever given the token.
            match non_empty(answer.json.get("@odata.nextLink")) {
                Some(next) if next.starts_with(&format!("{}/", self.microsoft_graph)) => {
                    url = next.to_string();
                }
                _ => break,
            }
        }
        Ok(transcripts)
    }

    async fn read_teams_content(
        &self,
        asker: &Asker,
        url: &str,
        age: Option<chrono::Duration>,
    ) -> Result<String, Stop> {
        const STEP: &str = "Microsoft Teams transcript download";
        let mut answer = self.get(url, &asker.access_token, "text/vtt", STEP).await?;
        // An organization may not let apps read who said what: the words come without it.
        let is_unattributed = answer.status == StatusCode::FORBIDDEN
            && teams_inner_error_code(&answer.json) == "SpeakerAttributionNotAllowed";
        if is_unattributed {
            let accept = "application/vnd.microsoft.graph.transcript+text";
            answer = self.get(url, &asker.access_token, accept, STEP).await?;
        }
        if answer.status == StatusCode::NOT_FOUND {
            return Err(Stop::Answer(unavailable(
                UnavailableReason::NotReady,
                "Microsoft Teams is still preparing this meeting's transcript. Try again in a few minutes.",
            )));
        }
        if !answer.status.is_success() {
            return Err(teams_refusal(&answer, asker, age));
        }
        Ok(answer.body)
    }
}

#[derive(Debug, PartialEq)]
enum ZoomLook {
    Found(Vec<Remark>),
    NotReady,
    Nothing,
    Deleted,
    MissingScope,
}

fn zoom_found(lines: Vec<Remark>) -> TranscriptRead {
    TranscriptRead::Found {
        lines,
        format: TranscriptFormat::WebVtt,
    }
}

fn zoom_refusal(answer: &Answer, asker: &Asker) -> Result<ZoomLook, Stop> {
    let code = error_code(&answer.json);
    let summary = error_summary(answer, asker);
    if code == "4711"
        || summary
            .to_ascii_lowercase()
            .contains("does not contain scopes")
    {
        return Ok(ZoomLook::MissingScope);
    }
    if code == "124" || answer.status == StatusCode::UNAUTHORIZED {
        return Err(Stop::Answer(unavailable(
            UnavailableReason::ConnectionProblem,
            if asker.is_sign_in {
                format!("Zoom no longer accepts OneUptime's sign-in. Reconnect Zoom in Project Settings > Workspace > Video Calls. ({summary})")
            } else {
                format!("Zoom rejected the access token of this connection's app. Check that the Server-to-Server OAuth app is still activated. ({summary})")
            },
        )));
    }
    if answer.status == StatusCode::TOO_MANY_REQUESTS {
        return Err(NoAnswer(format!(
            "Zoom is limiting requests from this account right now. Try again in a minute. ({summary})"
        ))
        .into());
    }
    if answer.status == StatusCode::FORBIDDEN {
        return Ok(ZoomLook::MissingScope);
    }
    // No recording, no meeting, or a kind of meeting that has none.
    if answer.status.is_client_error() || ["3301", "3001", "3322"].contains(&code.as_str()) {
        return Ok(ZoomLook::Nothing);
    }
    Err(NoAnswer(format!(
        "Zoom could not answer for the meeting's transcript (HTTP {}): {summary}",
        answer.status.as_u16()
    ))
    .into())
}

fn zoom_grants_transcripts(granted: &str) -> bool {
    granted_scopes(granted).any(|scope| {
        scope.starts_with("cloud_recording:read")
            || scope == "recording:read"
            || scope == "recording:read:admin"
    })
}

fn zoom_missing_scope_message(is_sign_in: bool) -> &'static str {
    if is_sign_in {
        "OneUptime's sign-in to Zoom cannot read transcripts yet. Reconnect Zoom in Project Settings > Workspace > Video Calls and allow it to read recordings and transcripts. If Zoom does not ask, your OneUptime server's Zoom app needs the cloud_recording:read:list_recording_files and cloud_recording:read:meeting_transcript scopes first."
    } else {
        "This connection's Zoom app cannot read transcripts. On the app's Scopes page in the Zoom App Marketplace, add cloud_recording:read:list_recording_files:admin and cloud_recording:read:meeting_transcript:admin (or recording:read:admin on an older app)."
    }
}

/// Where this account's requests go, as its sign-in said: only ever a Zoom host
/// (`ZoomMeetingClient.getApiBaseUrl`).
fn zoom_api_base_url(said: &str) -> String {
    let host = Url::parse(said).ok().and_then(|url| {
        let host = url.host_str()?.to_lowercase();
        let is_zooms = url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && (host == "zoom.us" || host.ends_with(".zoom.us"));
        is_zooms.then(|| match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host,
        })
    });
    format!("https://{}/v2", host.as_deref().unwrap_or("api.zoom.us"))
}

/// `ZoomMeetingClient.isZoomJoinUrl`.
fn is_zoom_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| {
        let host = url.host_str().unwrap_or_default().to_lowercase();
        url.scheme() == "https"
            && ["zoom.us", "zoomgov.com"].iter().any(|zooms| {
                host.strip_suffix(zooms)
                    .is_some_and(|before| before.is_empty() || before.ends_with('.'))
            })
    })
}

struct Conference {
    name: String,
    started_at: Option<DateTime<Utc>>,
    ended_at: Option<DateTime<Utc>>,
}

struct MeetList<'a> {
    path: &'a str,
    page_size: u32,
    key: &'a str,
    step: &'a str,
    filter: Option<String>,
    max_items: usize,
}

fn meet_entry(
    entry: &Map<String, Value>,
    names: &HashMap<String, String>,
    first_start: Option<DateTime<Utc>>,
) -> Option<Remark> {
    let text = entry.get("text").and_then(Value::as_str)?.trim();
    if text.is_empty() {
        return None;
    }
    let speaker = non_empty(entry.get("participant")).and_then(|id| names.get(id).cloned());
    let offset = match (first_start, time_of(entry.get("startTime"))) {
        (Some(first), Some(at)) => Some(seconds_between(first, at)),
        _ => None,
    };
    Some(Remark {
        offset_in_seconds: offset,
        speaker,
        text: text.to_string(),
    })
}

fn meet_refusal(answer: &Answer, asker: &Asker) -> Stop {
    let summary = error_summary(answer, asker);
    let owner = asker.connected_account.as_deref().filter(|o| !o.is_empty());
    let (reason, message) = if answer.body.contains("SERVICE_DISABLED") {
        let whose = if asker.is_sign_in {
            format!("The Google Meet REST API is not enabled for the Google Cloud project of this OneUptime server's Google app. Ask your server administrator to enable it under APIs & Services. ({summary})")
        } else {
            format!("The Google Meet REST API is not enabled for the service account's Google Cloud project. Enable it in the Google Cloud console under APIs & Services. ({summary})")
        };
        (UnavailableReason::PermissionMissing, whose)
    } else {
        match answer.status {
            StatusCode::UNAUTHORIZED if asker.is_sign_in => {
                let who = owner.map(|o| format!(" for {o}")).unwrap_or_default();
                (
                    UnavailableReason::ConnectionProblem,
                    format!("Google no longer accepts OneUptime's sign-in{who}. Reconnect Google Meet in Project Settings > Workspace > Video Calls. ({summary})"),
                )
            }
            StatusCode::UNAUTHORIZED => (
                UnavailableReason::ConnectionProblem,
                format!("Google did not accept the service account's token. Check the connection in Project Settings > Workspace > Video Calls. ({summary})"),
            ),
            StatusCode::FORBIDDEN => {
                let who = owner.map(|o| format!(" as {o}")).unwrap_or_default();
                (
                    UnavailableReason::PermissionMissing,
                    format!("Google did not let OneUptime read this call's transcript{who}. OneUptime can read the transcripts of the meetings it created, with the same permission it creates them with. ({summary})"),
                )
            }
            StatusCode::NOT_FOUND => (
                UnavailableReason::NoMeeting,
                format!("Google Meet no longer has this call's meeting space. ({summary})"),
            ),
            StatusCode::TOO_MANY_REQUESTS => {
                return NoAnswer(format!("Google is limiting requests from this account right now. Try again in a minute. ({summary})")).into();
            }
            status => {
                let message = format!(
                    "Google Meet could not answer for this call's transcript (HTTP {}): {summary}",
                    status.as_u16()
                );
                if !status.is_client_error() {
                    return NoAnswer(message).into();
                }
                (UnavailableReason::NotSupported, message)
            }
        }
    };
    Stop::Answer(unavailable(reason, message))
}

fn teams_grants_transcripts(granted: &str) -> bool {
    granted_scopes(granted).any(|scope| {
        // Microsoft may name it with the resource it is of: `https://graph.microsoft.com/…`.
        let name = scope.rsplit('/').next().unwrap_or(scope);
        name.eq_ignore_ascii_case("OnlineMeetingTranscript.Read.All")
    })
}

fn teams_missing_permission_message(asker: &Asker) -> &'static str {
    if asker.is_sign_in {
        "OneUptime's sign-in to Microsoft Teams cannot read meeting transcripts yet. Reconnect Microsoft Teams in Project Settings > Workspace > Video Calls while Record and transcribe incident calls is on, and have a Microsoft 365 administrator approve reading meeting transcripts."
    } else {
        "This connection's app registration cannot read meeting transcripts. In the Microsoft Entra admin center, add the OnlineMeetingTranscript.Read.All application permission to it and grant admin consent."
    }
}

fn teams_refusal(answer: &Answer, asker: &Asker, age: Option<chrono::Duration>) -> Stop {
    let summary = error_summary(answer, asker);
    if teams_inner_error_code(&answer.json) == "GraphAccessToTranscriptsDisabled" {
        return Stop::Answer(unavailable(
            UnavailableReason::PermissionMissing,
            format!("A Microsoft 365 administrator turned off apps' access to meeting transcripts for your organization, so OneUptime cannot read this meeting's transcript. In Teams, open the meeting's recap, download the transcript as a .vtt file, and add it here. ({summary})"),
        ));
    }
    let (reason, message) = match answer.status {
        StatusCode::UNAUTHORIZED => (
            UnavailableReason::ConnectionProblem,
            if asker.is_sign_in {
                let label = asker
                    .connected_account
                    .as_deref()
                    .filter(|label| !label.is_empty())
                    .unwrap_or("the Microsoft Teams account");
                format!("Microsoft no longer accepts OneUptime's sign-in for {label}. Reconnect Microsoft Teams in Project Settings > Workspace > Video Calls. ({summary})")
            } else {
                format!("Microsoft Graph did not accept the app registration's token. Check the connection in Project Settings > Workspace > Video Calls. ({summary})")
            },
        ),
        StatusCode::FORBIDDEN
            if !asker.is_sign_in
                && summary
                    .to_ascii_lowercase()
                    .contains("application access policy") =>
        {
            let label = asker.organizer_user_id.trim();
            (
                UnavailableReason::PermissionMissing,
                format!("Microsoft Teams has no application access policy that lets this app read the organizer's meetings. In Teams PowerShell run: Grant-CsApplicationAccessPolicy -PolicyName OneUptime-Meetings -Identity \"{label}\". It can take up to 30 minutes to apply. ({summary})"),
            )
        }
        StatusCode::FORBIDDEN => (
            UnavailableReason::PermissionMissing,
            format!("{} ({summary})", teams_missing_permission_message(asker)),
        ),
        StatusCode::NOT_FOUND if age.is_some_and(|age| age > chrono::Duration::days(60)) => (
            UnavailableReason::Expired,
            format!("Microsoft Teams keeps a meeting for apps to read for 60 days after it ends, and this call is older. The transcript is still in the meeting's recap in Teams: you can add it yourself. ({summary})"),
        ),
        StatusCode::NOT_FOUND => (
            UnavailableReason::NoMeeting,
            format!("Microsoft Teams has no record of this meeting. ({summary})"),
        ),
        StatusCode::TOO_MANY_REQUESTS => {
            return NoAnswer(format!("Microsoft Graph is limiting requests from this app right now. Try again in a minute. ({summary})")).into();
        }
        status => {
            let message = format!(
                "Microsoft Teams could not answer for this meeting's transcript (HTTP {}): {summary}",
                status.as_u16()
            );
            if !status.is_client_error() {
                return NoAnswer(message).into();
            }
            (UnavailableReason::NotSupported, message)
        }
    };
    Stop::Answer(unavailable(reason, message))
}

fn teams_inner_error_code(json: &Map<String, Value>) -> &str {
    let error = json.get("error");
    ["innerError", "innererror"]
        .iter()
        .find_map(|key| non_empty(error?.get(*key)?.get("code")))
        .unwrap_or_default()
}

/// Microsoft Teams starts a cue before the transcript does when somebody was already talking:
/// its time is the start of the call (`clampNegativeCueTimes`).
fn clamp_negative_cue_times(content: &str) -> String {
    const START_OF_CALL: &str = "00:00:00.000";
    let lines: Vec<String> = content
        .split('\n')
        .map(|line| {
            let Some((start, after)) = line.split_once("-->") else {
                return line.to_string();
            };
            let start = start.trim();
            let mut after = after.trim().split(' ');
            let end = after.next().unwrap_or_default();
            if !start.starts_with('-') && !end.starts_with('-') {
                return line.to_string();
            }
            let clamp = |time| {
                if str::starts_with(time, '-') {
                    START_OF_CALL
                } else {
                    time
                }
            };
            let mut clamped = format!("{} --> {}", clamp(start), clamp(end));
            for setting in after {
                clamped.push(' ');
                clamped.push_str(setting);
            }
            clamped.trim_end().to_string()
        })
        .collect();
    lines.join("\n")
}

fn granted_scopes(granted: &str) -> impl Iterator<Item = &str> {
    granted
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|scope| !scope.is_empty())
}

/// What a provider's refusal says, in a line and without the token it was asked with
/// (`summarizeErrorBody`).
fn error_summary(answer: &Answer, asker: &Asker) -> String {
    let error = answer.json.get("error");
    let said = [
        answer.json.get("error_description"),
        answer.json.get("reason"),
        answer.json.get("message"),
        error.and_then(|error| error.get("message")),
        error,
    ]
    .into_iter()
    .find_map(|said| {
        said.and_then(Value::as_str)
            .map(str::trim)
            .filter(|said| !said.is_empty())
    })
    .unwrap_or_else(|| answer.body.trim());
    if said.is_empty() {
        return format!("HTTP {}", answer.status.as_u16());
    }
    let words: Vec<&str> = said.split_whitespace().collect();
    let mut summary = words.join(" ");
    if !asker.access_token.is_empty() {
        summary = summary.replace(&asker.access_token, "[REDACTED]");
    }
    if text::utf16_len(&summary) > MAX_ERROR_SUMMARY_LENGTH {
        summary = format!(
            "{}…",
            text::utf16_prefix(&summary, MAX_ERROR_SUMMARY_LENGTH - 1)
        );
    }
    summary
}

/// The code of a provider's refusal (`readErrorCode`).
fn error_code(json: &Map<String, Value>) -> String {
    let as_text = |value: Option<&Value>| match value {
        Some(Value::String(code)) => Some(code.clone()),
        Some(Value::Number(code)) => Some(code.to_string()),
        _ => None,
    };
    match json.get("error") {
        Some(Value::Object(error)) => as_text(error.get("code"))
            .or_else(|| non_empty(error.get("status")).map(str::to_string)),
        Some(Value::String(error)) => Some(error.clone()),
        _ => None,
    }
    .or_else(|| as_text(json.get("code")))
    .unwrap_or_default()
}

fn non_empty(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn time_of(value: Option<&Value>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(non_empty(value)?)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

/// How long after `from` `to` is, never less than nothing.
fn seconds_between(from: DateTime<Utc>, to: DateTime<Utc>) -> f64 {
    ((to - from).num_milliseconds() as f64 / 1_000.0).max(0.0)
}

/// `encodeURIComponent`, for a path's segment.
fn encode(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
#[path = "providers_tests.rs"]
mod tests;
