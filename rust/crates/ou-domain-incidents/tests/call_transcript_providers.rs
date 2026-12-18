//! A call's transcript asked of Zoom, Google Meet and Microsoft Graph, each a local fake that
//! answers what the real one does: which requests are made and as whom, the remarks read from
//! the answers, and what each refusal means for the transcript.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_domain_incidents::call_transcripts::providers::{
    Asker, TranscriptProviders, TranscriptRead, UnavailableReason,
};
use ou_domain_incidents::call_transcripts::text::Remark;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const VTT: &str =
    "WEBVTT\n\n1\n00:00:05.000 --> 00:00:09.000\nPriya Shah: Checkout is timing out.\n";

/// What the fake answers for a path (with its query, or without), and what it was asked.
#[derive(Default)]
struct Provider {
    answers: HashMap<String, (u16, String)>,
    asked: Vec<(String, String, String)>,
}

#[derive(Clone)]
struct Fake {
    provider: Arc<Mutex<Provider>>,
    origin: String,
}

async fn answer(State(provider): State<Arc<Mutex<Provider>>>, request: Request) -> Response {
    let header = |name: &str| {
        let value = request.headers().get(name);
        value
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };
    let path = request.uri().path().to_string();
    let query = request.uri().query().unwrap_or_default();
    let whole = format!("{path}?{query}");
    let accept = header("accept");
    let mut provider = provider.lock();
    provider
        .asked
        .push((whole.clone(), header("authorization"), accept.clone()));
    let with_accept = format!("{path} {accept}");
    let found = [with_accept, whole, path]
        .iter()
        .find_map(|key| provider.answers.get(key).cloned());
    let (status, body) = found.unwrap_or((404, json!({ "message": "Not here." }).to_string()));
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::IM_A_TEAPOT);
    (status, body).into_response()
}

impl Fake {
    async fn start() -> TestResult<Self> {
        let provider = Arc::new(Mutex::new(Provider::default()));
        let app = Router::new()
            .fallback(answer)
            .with_state(Arc::clone(&provider));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { provider, origin })
    }

    fn says(&self, path: &str, status: u16, body: impl ToString) -> &Self {
        let answer = (status, body.to_string());
        self.provider
            .lock()
            .answers
            .insert(path.to_string(), answer);
        self
    }

    fn asked(&self) -> Vec<String> {
        let provider = self.provider.lock();
        provider
            .asked
            .iter()
            .map(|(path, ..)| path.clone())
            .collect()
    }

    fn providers(&self) -> TranscriptProviders {
        TranscriptProviders::at(&self.origin)
    }
}

fn sign_in(scope: &str) -> Asker {
    Asker {
        access_token: "the-token".to_string(),
        is_sign_in: true,
        granted_scope: Some(scope.to_string()),
        connected_account: Some("priya@acme.test".to_string()),
        ..Asker::default()
    }
}

fn app() -> Asker {
    Asker {
        access_token: "the-token".to_string(),
        organizer_user_id: "organizer-1".to_string(),
        ..Asker::default()
    }
}

fn remark(offset: f64, speaker: &str, text: &str) -> Remark {
    Remark {
        offset_in_seconds: Some(offset),
        speaker: Some(speaker.to_string()).filter(|name| !name.is_empty()),
        text: text.to_string(),
    }
}

fn lines_of(read: TranscriptRead) -> Vec<Remark> {
    match read {
        TranscriptRead::Found { lines, .. } => lines,
        TranscriptRead::Unavailable { .. } => Vec::new(),
    }
}

fn reason_of(read: &TranscriptRead) -> Option<UnavailableReason> {
    match read {
        TranscriptRead::Found { .. } => None,
        TranscriptRead::Unavailable { reason, .. } => Some(*reason),
    }
}

fn message_of(read: &TranscriptRead) -> &str {
    match read {
        TranscriptRead::Found { .. } => "",
        TranscriptRead::Unavailable { message, .. } => message,
    }
}

#[tokio::test]
async fn zooms_transcript_is_read_from_the_recording_or_the_meetings_summary() -> TestResult {
    let zoom = Fake::start().await?;
    let file = format!("{}/zoom/files/1.vtt", zoom.origin);
    zoom.says(
        "/zoom/v2/meetings/812/recordings",
        200,
        json!({ "recording_files": [
            { "file_type": "MP4", "status": "completed", "download_url": "https://zoom.us/rec/1" },
            { "file_type": "TRANSCRIPT", "status": "completed", "download_url": file },
        ]}),
    )
    .says("/zoom/files/1.vtt", 200, VTT);
    let read = zoom.providers().read_zoom(&app(), " 812 ").await;
    let read = read.map_err(|error| error.0)?;
    assert_eq!(
        lines_of(read),
        [remark(5.0, "Priya Shah", "Checkout is timing out.")]
    );
    assert_eq!(
        zoom.asked(),
        ["/zoom/v2/meetings/812/recordings?", "/zoom/files/1.vtt?"]
    );
    let asked = zoom.provider.lock().asked.clone();
    assert!(asked
        .iter()
        .all(|(_, token, _)| token == "Bearer the-token"));

    // No recording: AI Companion's meeting summary may have one.
    zoom.says(
        "/zoom/v2/meetings/812/recordings",
        404,
        json!({ "code": 3301, "message": "This recording does not exist." }),
    )
    .says(
        "/zoom/v2/meetings/812/transcript",
        200,
        json!({ "can_download": true, "download_url": file }),
    );
    let read = zoom.providers().read_zoom(&app(), "812").await;
    assert_eq!(lines_of(read.map_err(|error| error.0)?).len(), 1);
    Ok(())
}

#[tokio::test]
async fn what_zoom_refuses_says_what_to_do() -> TestResult {
    let zoom = Fake::start().await?;
    let (recordings, transcript) = (
        "/zoom/v2/meetings/812/recordings",
        "/zoom/v2/meetings/812/transcript",
    );
    let read = |asker: Asker| {
        let providers = zoom.providers();
        async move {
            let read = providers.read_zoom(&asker, "812").await;
            read.map(|read| (reason_of(&read), message_of(&read).to_string()))
                .map_err(|error| error.0)
        }
    };
    use UnavailableReason as Why;

    // Neither place has one.
    assert_eq!(read(app()).await?.0, Some(Why::NotTranscribed));
    // Still being prepared, in either.
    zoom.says(
        recordings,
        200,
        json!({ "recording_files": [{ "file_type": "MP4", "status": "processing" }] }),
    );
    assert_eq!(read(app()).await?.0, Some(Why::NotReady));
    zoom.says(recordings, 404, "{}").says(
        transcript,
        200,
        json!({ "can_download": false, "download_restriction_reason": "DELETED_OR_TRASHED" }),
    );
    assert_eq!(read(app()).await?.0, Some(Why::Expired));
    // An app without the scope, and a sign-in without it, which is not even asked about.
    zoom.says(
        recordings,
        400,
        json!({ "code": 4711, "message": "Invalid access token, does not contain scopes" }),
    );
    let (reason, message) = read(app()).await?;
    assert_eq!(reason, Some(Why::PermissionMissing));
    assert!(message.contains("cloud_recording:read:meeting_transcript:admin"));
    let before = zoom.asked().len();
    let (reason, message) = read(sign_in("meeting:write:meeting user:read:user")).await?;
    assert_eq!(reason, Some(Why::PermissionMissing));
    assert!(message.starts_with("OneUptime's sign-in to Zoom cannot read transcripts yet."));
    assert_eq!(zoom.asked().len(), before);
    // A sign-in that no longer works says so, without its token.
    zoom.says(
        recordings,
        401,
        json!({ "code": 124, "message": "Invalid  access token the-token" }),
    );
    let (reason, message) = read(sign_in("cloud_recording:read:list_recording_files")).await?;
    assert_eq!(reason, Some(Why::ConnectionProblem));
    assert_eq!(
        message,
        "Zoom no longer accepts OneUptime's sign-in. Reconnect Zoom in Project Settings > Workspace > Video Calls. (Invalid access token [REDACTED])"
    );
    // Too many requests, or a Zoom that is down, is no answer.
    zoom.says(recordings, 429, json!({ "message": "Slow down" }));
    let error = read(app()).await.err().unwrap_or_default();
    assert_eq!(
        error,
        "Zoom is limiting requests from this account right now. Try again in a minute. (Slow down)"
    );
    zoom.says(recordings, 503, "");
    let error = read(app()).await.err().unwrap_or_default();
    assert_eq!(
        error,
        "Zoom could not answer for the meeting's transcript (HTTP 503): HTTP 503"
    );
    // A link to anywhere else is not followed with the token.
    zoom.says(
        recordings,
        200,
        json!({ "recording_files": [
            { "file_type": "CC", "download_url": "https://evil.test/1.vtt" }
        ]}),
    );
    let error = read(app()).await.err().unwrap_or_default();
    assert!(error.contains("not on a Zoom host"), "{error}");
    Ok(())
}

#[tokio::test]
async fn google_meets_transcripts_are_read_of_every_time_people_met() -> TestResult {
    let meet = Fake::start().await?;
    let at = |minute: u32, second: u32| format!("2026-12-17T09:{minute:02}:{second:02}Z");
    meet.says(
        "/meet/v2/conferenceRecords?pageSize=100&filter=space.name+%3D+%22spaces%2Fabc-1%22",
        200,
        json!({
            "conferenceRecords": [
                { "name": "conferenceRecords/b", "startTime": at(30, 0), "endTime": at(40, 0) },
            ],
            "nextPageToken": "more"
        }),
    )
    .says(
        "/meet/v2/conferenceRecords?pageSize=100&filter=space.name+%3D+%22spaces%2Fabc-1%22&pageToken=more",
        200,
        json!({ "conferenceRecords": [
            { "name": "conferenceRecords/a", "startTime": at(0, 0), "endTime": at(10, 0) },
            { "name": "somethingElse/c" },
        ]}),
    )
    .says(
        "/meet/v2/conferenceRecords/a/transcripts",
        200,
        json!({ "transcripts": [
            { "name": "conferenceRecords/a/transcripts/1", "state": "FILE_GENERATED" }
        ]}),
    )
    .says(
        "/meet/v2/conferenceRecords/b/transcripts",
        200,
        json!({ "transcripts": [
            { "name": "conferenceRecords/b/transcripts/1", "state": "ENDED" },
            { "name": "conferenceRecords/b/transcripts/2", "state": "STARTED" },
        ]}),
    )
    .says(
        "/meet/v2/conferenceRecords/a/participants",
        200,
        json!({ "participants": [
            { "name": "conferenceRecords/a/participants/p", "signedinUser": { "displayName": " Priya Shah " } },
            { "name": "conferenceRecords/a/participants/q", "phoneUser": {} },
        ]}),
    )
    .says("/meet/v2/conferenceRecords/b/participants", 200, json!({}))
    .says(
        "/meet/v2/conferenceRecords/a/transcripts/1/entries",
        200,
        json!({ "transcriptEntries": [
            { "text": " Checkout is down. ", "participant": "conferenceRecords/a/participants/p", "startTime": at(1, 5) },
            { "text": "  ", "startTime": at(1, 6) },
        ]}),
    )
    .says(
        "/meet/v2/conferenceRecords/b/transcripts/1/entries",
        200,
        json!({ "transcriptEntries": [
            { "text": "Back up.", "participant": "conferenceRecords/b/participants/z", "startTime": at(31, 0) }
        ]}),
    );
    let now = Utc::now();
    let asker = sign_in("https://www.googleapis.com/auth/meetings.space.created");
    let providers = meet.providers();
    let read = providers.read_google_meet(&asker, "spaces/abc-1", now);
    assert_eq!(
        lines_of(read.await.map_err(|error| error.0)?),
        [
            remark(65.0, "Priya Shah", "Checkout is down."),
            remark(1860.0, "", "Back up."),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn what_google_meet_refuses_says_what_to_do() -> TestResult {
    let meet = Fake::start().await?;
    let records = "/meet/v2/conferenceRecords";
    let now = "2026-12-17T10:00:00Z".parse::<DateTime<Utc>>()?;
    let read = |asker: Asker, space: &'static str| {
        let providers = meet.providers();
        async move {
            let read = providers.read_google_meet(&asker, space, now).await;
            read.map(|read| (reason_of(&read), message_of(&read).to_string()))
                .map_err(|error| error.0)
        }
    };
    use UnavailableReason as Why;

    assert_eq!(
        read(app(), "abc-defg-hij").await?.0,
        Some(Why::NotSupported)
    );
    assert!(meet.asked().is_empty());
    meet.says(records, 200, json!({}));
    assert_eq!(read(app(), "spaces/a").await?.0, Some(Why::NoMeeting));
    let ended = |ended: &str| json!({ "conferenceRecords": [{ "name": "conferenceRecords/a", "endTime": ended }] });
    meet.says(records, 200, ended("2026-12-17T09:00:00Z")).says(
        "/meet/v2/conferenceRecords/a/transcripts",
        200,
        json!({}),
    );
    assert_eq!(read(app(), "spaces/a").await?.0, Some(Why::NotTranscribed));
    let transcript = |state: &str| json!({ "transcripts": [{ "name": "conferenceRecords/a/transcripts/1", "state": state }] });
    meet.says(
        "/meet/v2/conferenceRecords/a/transcripts",
        200,
        transcript("STARTED"),
    );
    let (reason, message) = read(app(), "spaces/a").await?;
    assert_eq!(reason, Some(Why::NotReady));
    assert!(message.starts_with("Transcription is still running"));
    meet.says(
        "/meet/v2/conferenceRecords/a/transcripts",
        200,
        transcript("ENDED"),
    )
    .says("/meet/v2/conferenceRecords/a/participants", 200, json!({}))
    .says(
        "/meet/v2/conferenceRecords/a/transcripts/1/entries",
        200,
        json!({}),
    );
    assert_eq!(read(app(), "spaces/a").await?.0, Some(Why::NotReady));
    meet.says(records, 200, ended("2026-11-01T09:00:00Z"));
    assert_eq!(read(app(), "spaces/a").await?.0, Some(Why::Expired));

    let refusal =
        json!({ "error": { "code": 403, "message": "No", "status": "PERMISSION_DENIED" } });
    meet.says(records, 403, &refusal);
    let (reason, message) = read(sign_in(""), "spaces/a").await?;
    assert_eq!(reason, Some(Why::PermissionMissing));
    assert!(message.contains("read this call's transcript as priya@acme.test."));
    meet.says(
        records,
        403,
        "{\"error\":{\"message\":\"SERVICE_DISABLED\"}}",
    );
    let (_, message) = read(app(), "spaces/a").await?;
    assert!(message.starts_with("The Google Meet REST API is not enabled"));
    meet.says(records, 401, &refusal);
    let (reason, message) = read(sign_in(""), "spaces/a").await?;
    assert_eq!(reason, Some(Why::ConnectionProblem));
    assert!(message.contains("OneUptime's sign-in for priya@acme.test. Reconnect Google Meet"));
    meet.says(records, 500, "");
    assert!(read(app(), "spaces/a").await.is_err());
    Ok(())
}

#[tokio::test]
async fn microsoft_teams_transcripts_are_read_in_the_order_they_were_made() -> TestResult {
    let graph = Fake::start().await?;
    let meeting = "/graph/v1.0/me/onlineMeetings/MSo1%2BNQ%3D%3D/transcripts";
    let next = format!("{}/graph/v1.0/page-2", graph.origin);
    graph
        .says(
            meeting,
            200,
            json!({
                "value": [{ "id": "late/1", "createdDateTime": "2026-12-17T09:10:00Z" }],
                "@odata.nextLink": next
            }),
        )
        .says(
            "/graph/v1.0/page-2",
            200,
            json!({
                "value": [{ "id": "early", "createdDateTime": "2026-12-17T09:00:00Z" }],
                // A page anywhere else is never asked for.
                "@odata.nextLink": "https://evil.test/v1.0/page-3"
            }),
        )
        .says(
            &format!("{meeting}/early/content"),
            200,
            "WEBVTT\n\n-00:00:02.000 --> 00:00:01.000\n<v Priya Shah>Checkout is down.</v>\n",
        )
        .says(
            &format!("{meeting}/late%2F1/content text/vtt"),
            403,
            json!({ "error": { "code": "Forbidden", "innerError": { "code": "SpeakerAttributionNotAllowed" } } }),
        )
        .says(
            &format!("{meeting}/late%2F1/content application/vnd.microsoft.graph.transcript+text"),
            200,
            "WEBVTT\n\n00:00:03.000 --> 00:00:04.000\nIt is back.\n",
        );
    let asker = sign_in("https://graph.microsoft.com/OnlineMeetingTranscript.Read.All User.Read");
    let providers = graph.providers();
    let read = providers.read_microsoft_teams(&asker, "MSo1+NQ==", None, Utc::now());
    assert_eq!(
        lines_of(read.await.map_err(|error| error.0)?),
        [
            remark(0.0, "Priya Shah", "Checkout is down."),
            remark(603.0, "", "It is back."),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn what_microsoft_teams_refuses_says_what_to_do() -> TestResult {
    let graph = Fake::start().await?;
    let meeting = "/graph/v1.0/users/organizer-1/onlineMeetings/m1/transcripts";
    let mine = "/graph/v1.0/me/onlineMeetings/m1/transcripts";
    let now = Utc::now();
    let read = |asker: Asker, age: Duration| {
        let providers = graph.providers();
        async move {
            let read = providers
                .read_microsoft_teams(&asker, "m1", Some(now - age), now)
                .await;
            read.map(|read| (reason_of(&read), message_of(&read).to_string()))
                .map_err(|error| error.0)
        }
    };
    use UnavailableReason as Why;
    let (hour, months) = (Duration::hours(1), Duration::days(61));

    let (reason, message) = read(app(), hour).await?;
    assert_eq!(reason, Some(Why::NoMeeting));
    assert_eq!(
        message,
        "Microsoft Teams has no record of this meeting. (Not here.)"
    );
    assert_eq!(read(app(), months).await?.0, Some(Why::Expired));
    graph.says(meeting, 200, json!({ "value": [] }));
    assert_eq!(read(app(), hour).await?.0, Some(Why::NotTranscribed));
    graph.says(meeting, 200, json!({ "value": [{ "id": "t" }] }));
    assert_eq!(read(app(), hour).await?.0, Some(Why::NotReady));
    let refusal = |message: &str, inner: &str| -> Value {
        json!({ "error": { "message": message, "innerError": { "code": inner } } })
    };
    graph.says(
        meeting,
        403,
        refusal("No application access policy found for this app", ""),
    );
    let (reason, message) = read(app(), hour).await?;
    assert_eq!(reason, Some(Why::PermissionMissing));
    assert!(message.contains("-Identity \"organizer-1\"."), "{message}");
    graph.says(
        meeting,
        403,
        refusal("No", "GraphAccessToTranscriptsDisabled"),
    );
    let (_, message) = read(app(), hour).await?;
    assert!(message.starts_with("A Microsoft 365 administrator turned off"));
    // A sign-in that was not allowed to is not asked with.
    let before = graph.asked().len();
    let (reason, message) = read(sign_in("OnlineMeetings.ReadWrite"), hour).await?;
    assert_eq!(reason, Some(Why::PermissionMissing));
    assert!(message.starts_with("OneUptime's sign-in to Microsoft Teams cannot read"));
    assert_eq!(graph.asked().len(), before);
    graph.says(mine, 401, refusal("Expired", ""));
    let (reason, message) = read(sign_in(""), hour).await?;
    assert_eq!(reason, Some(Why::ConnectionProblem));
    assert!(message.contains("OneUptime's sign-in for priya@acme.test. Reconnect"));
    graph.says(mine, 429, refusal("Busy", ""));
    let error = read(sign_in(""), hour).await.err().unwrap_or_default();
    assert!(error.starts_with("Microsoft Graph is limiting requests"));
    Ok(())
}
