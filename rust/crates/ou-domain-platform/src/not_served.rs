//! What a OneUptime server has no port of yet, refused rather than made up.
//!
//! Node connects to data sources through its connectors
//! (`ConnectorRegistry`) and queries a project's metrics with its PromQL
//! engine (`runProjectMetricsQuery`), signs in to video call providers
//! (`VideoCallOAuthAPI`) and reads other tools with its importers
//! (`ToolImportAPI`). A server built on PostgreSQL mounts the platform's
//! routes with [`NotServed`] in their place: each refuses, in Node's words
//! where Node refuses too (signing in to a video call provider, or taking
//! Zoom's events, where the installation has not set its app up), and
//! otherwise saying that this server does not serve it yet. Its status
//! checks are the server's own, and the platform's routes are mounted
//! without them ([`crate::build_api_router`],
//! [`crate::build_router_without_probes`]).

use crate::state::{
    DataSourceExecutor, DataSourceQueryRequest, DataSourceQueryResult, DataSourceRecord,
    HealthProbe, ImporterClient, OAuthProvider, ToolImportOutcomeCounts, ToolImportReadOutput,
    ToolImportSource,
};
use async_trait::async_trait;
use ou_config::{js, EnvSource};
use serde_json::Value;

/// `VideoCallOAuthAPI`'s refusal of Zoom's events where the installation
/// has not set them up.
pub const ZOOM_EVENTS_NOT_SET_UP: &str = "Zoom events are not set up on this server: ZOOM_APP_CLIENT_ID or ZOOM_APP_WEBHOOK_SECRET_TOKEN is not set.";

/// What the platform's status checks answer when asked: the server answers
/// its own, and mounts the platform's routes without them.
pub const STATUS_CHECKS_ELSEWHERE: &str =
    "This server answers its status checks itself: the platform's routes are mounted without them.";

/// The video call apps an installation has set up, as Node's
/// `VideoCallOAuthApps.getCredentials` finds them in its environment: a
/// client ID that is something once trimmed, and a secret that is set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VideoCallApps {
    /// `ZOOM_APP_CLIENT_ID` and `ZOOM_APP_CLIENT_SECRET`.
    pub zoom: bool,
    /// `GOOGLE_MEET_APP_CLIENT_ID` and `GOOGLE_MEET_APP_CLIENT_SECRET`.
    pub google_meet: bool,
    /// `MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID` and
    /// `MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET`.
    pub microsoft_teams: bool,
    /// `ZOOM_APP_CLIENT_ID` and `ZOOM_APP_WEBHOOK_SECRET_TOKEN`, which Zoom's
    /// events need.
    pub zoom_events: bool,
}

impl VideoCallApps {
    /// The apps `env` sets up. Node reads each as `process.env[name] || null`:
    /// a name set to nothing is not set.
    pub fn from_env(env: &EnvSource) -> Self {
        let set = |name: &str| env.get(name).is_some_and(|value| !value.is_empty());
        let client_id = |name: &str| {
            env.get(name)
                .is_some_and(|value| !js::trim(value).is_empty())
        };
        Self {
            zoom: client_id("ZOOM_APP_CLIENT_ID") && set("ZOOM_APP_CLIENT_SECRET"),
            google_meet: client_id("GOOGLE_MEET_APP_CLIENT_ID")
                && set("GOOGLE_MEET_APP_CLIENT_SECRET"),
            microsoft_teams: client_id("MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID")
                && set("MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET"),
            zoom_events: set("ZOOM_APP_CLIENT_ID") && set("ZOOM_APP_WEBHOOK_SECRET_TOKEN"),
        }
    }
}

/// The data source connectors, video call sign-in, tool importers and
/// status checks of a server that has no port of them yet: each refuses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NotServed {
    video_call_apps: VideoCallApps,
}

impl NotServed {
    /// Refusals for an installation that has set up `video_call_apps`.
    pub fn new(video_call_apps: VideoCallApps) -> Self {
        Self { video_call_apps }
    }

    /// Refusals for the installation `env` describes.
    pub fn from_env(env: &EnvSource) -> Self {
        Self::new(VideoCallApps::from_env(env))
    }

    /// Signing in to the provider a route names (`zoom`, `google-meet` or
    /// `microsoft-teams`), refused: in `VideoCallOAuthApps`' words where the
    /// installation has not set its app up.
    fn video_call_refusal(&self, provider: &str) -> String {
        let (title, is_set_up) = match provider {
            "zoom" => ("Zoom", self.video_call_apps.zoom),
            "google-meet" => ("Google Meet", self.video_call_apps.google_meet),
            _ => ("Microsoft Teams", self.video_call_apps.microsoft_teams),
        };
        if is_set_up {
            format!("Connecting {title} by signing in is not served by this OneUptime server yet.")
        } else {
            format!(
                "Connecting {title} by signing in is not set up on this OneUptime server. Ask your server administrator to set up its {title} app, or connect your own {title} app instead."
            )
        }
    }
}

#[async_trait]
impl DataSourceExecutor for NotServed {
    async fn test_connection(&self, _source: &DataSourceRecord) -> Result<(), String> {
        Err("Connecting to a data source is not served by this OneUptime server yet.".to_string())
    }

    async fn execute_query(
        &self,
        request: DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        Err(match request.source {
            None => "Querying a project's metrics is not served by this OneUptime server yet.",
            Some(_) => "Querying a data source is not served by this OneUptime server yet.",
        }
        .to_string())
    }
}

#[async_trait]
impl OAuthProvider for NotServed {
    async fn authorize_url(&self, provider: &str, _state_token: &str) -> Result<String, String> {
        Err(self.video_call_refusal(provider))
    }

    async fn handle_callback(
        &self,
        provider: &str,
        _code: &str,
        _state_token: Option<&str>,
    ) -> Result<Value, String> {
        Err(self.video_call_refusal(provider))
    }

    async fn handle_webhook_event(
        &self,
        _provider: &str,
        _payload: &Value,
    ) -> Result<Value, String> {
        Err(if self.video_call_apps.zoom_events {
            "Zoom's events are not served by this OneUptime server yet.".to_string()
        } else {
            ZOOM_EVENTS_NOT_SET_UP.to_string()
        })
    }
}

/// Reading or importing another tool's records, refused.
fn importing_refused() -> String {
    "Importing from other tools is not served by this OneUptime server yet.".to_string()
}

#[async_trait]
impl ImporterClient for NotServed {
    async fn read_from_api(
        &self,
        _source: ToolImportSource,
        _region: Option<&str>,
        _api_key: &str,
        _api_key_id: Option<&str>,
        _api_url: Option<&str>,
    ) -> Result<ToolImportReadOutput, String> {
        Err(importing_refused())
    }

    async fn read_from_upload(
        &self,
        _source: ToolImportSource,
        _file_name: &str,
        _content: &str,
    ) -> Result<ToolImportReadOutput, String> {
        Err(importing_refused())
    }

    async fn import_selected(
        &self,
        _source: ToolImportSource,
        _selected_keys: &[String],
        _invite_team_id: Option<&str>,
    ) -> Result<(Value, ToolImportOutcomeCounts), String> {
        Err(importing_refused())
    }
}

#[async_trait]
impl HealthProbe for NotServed {
    async fn check_ready(&self) -> Result<(), String> {
        Err(STATUS_CHECKS_ELSEWHERE.to_string())
    }

    async fn check_live(&self) -> Result<(), String> {
        Err(STATUS_CHECKS_ELSEWHERE.to_string())
    }

    async fn check_database(&self) -> Result<(), String> {
        Err(STATUS_CHECKS_ELSEWHERE.to_string())
    }

    async fn check_global_cache(&self) -> Result<(), String> {
        Err(STATUS_CHECKS_ELSEWHERE.to_string())
    }

    async fn check_analytics_database(&self) -> Result<(), String> {
        Err(STATUS_CHECKS_ELSEWHERE.to_string())
    }
}
