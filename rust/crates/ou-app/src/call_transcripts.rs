//! The transcripts of incidents' calls on this server ([`CallTranscripts`]): asked of the
//! providers with the server's store of video call sign-ins, read by the projects' AI service,
//! and posted by the workspace messaging engine. The routes a person works on one with and the
//! jobs `VideoCall:GetIncidentCallTranscripts` and `VideoCall:DeleteTranscriptsOfRemovedSignIns`
//! share it.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_ai::AiService;
use ou_config::EnvSource;
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_db_pg::PgService;
use ou_domain_incidents::call_transcripts::providers::TranscriptProviders;
use ou_domain_incidents::call_transcripts::{
    CallTranscriptParts, CallTranscripts, ConnectionToken, ConnectionTokens, TokenError,
};
use ou_domain_incidents::LiveAiDraftProvider;
use ou_domain_platform::video_call_oauth::{LiveVideoCallOAuthProvider, VideoCallOAuthTokenStore};
use ou_notifications::video_calls::VideoCallProviderEndpoints;
use ou_workers::executors::workspace_summaries::workspace_bot_posts_with;
use sqlx::PgPool;
use uuid::Uuid;

/// The work on the transcripts of the calls in `pool`.
pub fn call_transcripts(
    pool: &PgPool,
    service: &Arc<PgService>,
    env: &EnvSource,
    ai_service: Arc<AiService>,
    messaging: Arc<dyn WorkspaceMessaging>,
) -> CallTranscripts {
    let ai = LiveAiDraftProvider::from_ai_service(ai_service, pool.clone())
        .with_encryption_secret(crate::keys::encryption_secret(env));
    let endpoints = VideoCallProviderEndpoints::from_env();
    let parts = CallTranscriptParts {
        ai: Arc::new(ai),
        tokens: Arc::new(VideoCallSignIns {
            pool: pool.clone(),
            store: video_call_sign_ins(env),
        }),
        providers: TranscriptProviders::new(&endpoints.microsoft_graph_origin),
        messaging,
        posts: workspace_bot_posts_with(pool.clone(), Arc::clone(service), env),
    };
    CallTranscripts::new(pool.clone(), Arc::clone(service), parts)
}

/// This server's video call sign-ins, with the provider apps it is configured with.
pub fn video_call_sign_ins(env: &EnvSource) -> VideoCallOAuthTokenStore {
    VideoCallOAuthTokenStore::new(
        LiveVideoCallOAuthProvider::from_env(env),
        crate::keys::encryption_secret(env),
        env.previous_encryption_secret(),
    )
}

struct VideoCallSignIns {
    pool: PgPool,
    store: VideoCallOAuthTokenStore,
}

#[async_trait]
impl ConnectionTokens for VideoCallSignIns {
    async fn token(&self, connection_id: Uuid) -> Result<ConnectionToken, TokenError> {
        let token = self
            .store
            .get_access_token(&self.pool, connection_id, None, Utc::now())
            .await
            .map_err(|error| token_error(&error))?;
        Ok(ConnectionToken {
            access_token: token.access_token,
            api_base_url: token.api_base_url,
        })
    }
}

/// The store says what went wrong in words. Only what is known to stay wrong is a refusal, which
/// stops a call being asked about: anything else may pass.
fn token_error(error: &str) -> TokenError {
    let said = error
        .strip_prefix("CouldNotFinish(\"")
        .and_then(|said| said.strip_suffix("\")"))
        .unwrap_or(error);
    let is_refused_request = ["400", "401", "403"]
        .iter()
        .any(|status| said.ends_with(&format!("returned HTTP {status}")));
    if is_refused_request {
        return TokenError::Refused(format!(
            "The provider no longer accepts this connection. Reconnect it in Project Settings > Workspace > Video Calls. ({said})"
        ));
    }
    let needs_set_up = [
        " has no ",
        " is missing ",
        " is not set up",
        " is not configured",
    ]
    .iter()
    .any(|words| said.contains(words));
    if needs_set_up {
        TokenError::Refused(said.to_string())
    } else {
        TokenError::NoAnswer(said.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_stays_wrong_stops_a_call_being_asked_about() {
        for refused in [
            "CouldNotFinish(\"OAuth provider returned HTTP 400\")",
            "Zoom connection has no refresh token. Reconnect Zoom in Project Settings > Workspace > Video Calls.",
            "Microsoft Teams app is missing tenantId.",
        ] {
            let error = token_error(refused);
            assert!(matches!(error, TokenError::Refused(_)), "{refused}");
        }
        for no_answer in [
            "CouldNotFinish(\"OAuth provider request timed out.\")",
            "CouldNotFinish(\"OAuth provider returned HTTP 503\")",
            "CouldNotFinish(\"OAuth provider returned HTTP 429\")",
            "pool timed out while waiting for an open connection",
        ] {
            let error = token_error(no_answer);
            assert!(matches!(error, TokenError::NoAnswer(_)), "{no_answer}");
        }
        assert_eq!(
            token_error("CouldNotFinish(\"OAuth provider returned HTTP 401\")"),
            TokenError::Refused("The provider no longer accepts this connection. Reconnect it in Project Settings > Workspace > Video Calls. (OAuth provider returned HTTP 401)".to_string())
        );
    }
}
