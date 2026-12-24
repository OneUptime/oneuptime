//! The voice of the calls that go out on the server's own Twilio account
//! (`Types/Call/ProjectCallVoice.ts`).

use ou_config::EnvSource;
use sqlx::PgPool;
use uuid::Uuid;

use super::ServerTelephonyConfig;
use crate::voice_sms::{get_call_voice, Sender};

/// Whether projects choose the voice of their calls through the server's Twilio account: what the
/// environment says, else what is `saved` in the Admin Dashboard. Anything but yes is no, and so
/// is a server that bills its projects for calls: it pays Twilio for the voices itself.
pub fn projects_choose_call_voice(
    env: &EnvSource,
    saved: Option<bool>,
    is_billing_enabled: bool,
) -> bool {
    let said = env.get_non_empty("GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE");
    let is_on = said.map_or(saved == Some(true), |said| said.eq_ignore_ascii_case("true"));
    is_on && !is_billing_enabled
}

impl ServerTelephonyConfig {
    /// Gives a call of a project that goes out on the server's Twilio account the voice the project
    /// chose, where projects may choose one (`CallService.getServerAccountCallVoice`).
    pub async fn speak_for_project(
        &self,
        sender: &mut Sender,
        project_id: Option<Uuid>,
        pool: &PgPool,
        is_billing_enabled: bool,
    ) {
        let (Sender::Twilio(twilio), Some(project_id)) = (sender, project_id) else {
            return;
        };
        if is_billing_enabled || !self.projects_choose_voice {
            return;
        }
        let chosen: Result<Option<Option<String>>, _> =
            sqlx::query_scalar(r#"SELECT "callVoice" FROM "Project" WHERE "_id" = $1"#)
                .bind(project_id)
                .fetch_optional(pool)
                .await;
        match chosen {
            Ok(chosen) => {
                if let Some(voice) = get_call_voice(chosen.flatten().as_deref()) {
                    twilio.account.call_voice = Some(voice.value.to_owned());
                }
            }
            // A voice never stops a call.
            Err(error) => {
                tracing::warn!(%project_id, %error, "A call speaks with the server's voice: the project's could not be read");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_choose_their_voice_only_where_the_server_says_so() {
        let asked = |said: &str, saved, is_billing_enabled| {
            let env = EnvSource::from_pairs([(
                "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE",
                said,
            )]);
            projects_choose_call_voice(&env, saved, is_billing_enabled)
        };
        assert!(asked("", Some(true), false));
        assert!(!asked("", Some(false), false));
        assert!(!asked("", None, false));
        // The environment wins, and what is neither yes nor no is no.
        assert!(asked(" TRUE ", Some(false), false));
        assert!(!asked("false", Some(true), false));
        assert!(!asked("yes", Some(true), false));
        // OneUptime's cloud pays for the voices of its account.
        assert!(!asked("true", Some(true), true));
        assert!(!asked("", Some(true), true));
    }
}
