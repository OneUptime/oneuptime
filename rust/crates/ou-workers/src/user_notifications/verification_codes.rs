//! The code that proves that an address or a number is somebody's, on its way to them.

use ou_i18n::{ServerTranslator, DEFAULT_LANGUAGE};
use ou_notifications::telephony_config::{
    build_channel_verification_call, build_channel_verification_email,
    build_channel_verification_sms, build_incoming_call_number_verification_sms,
};
use ou_notifications::voice_sms::CallWords;
use ou_notifications::whatsapp_templates::build_whatsapp_verification_code;
use uuid::Uuid;

use super::{ChannelDispatcher, NotificationAbout};
use crate::executors::owner_notifications::load_user_language;

/// What a code verifies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifiedMethod {
    Email,
    Sms,
    Call,
    WhatsApp,
    /// A number that the calls of an incoming call policy ring. Its code comes by SMS.
    IncomingCallNumber,
}

impl ChannelDispatcher {
    /// Sends `code` to `destination`, which `user_id` added in `project_id`: an SMS and a call in
    /// the language they read. When it does not go out, answers why, as its sender says it.
    pub async fn send_verification_code(
        &self,
        method: VerifiedMethod,
        destination: &str,
        code: &str,
        project_id: Option<Uuid>,
        user_id: Option<Uuid>,
    ) -> Result<(), String> {
        let about = NotificationAbout {
            project_id,
            user_id,
            is_sensitive: true,
            ..NotificationAbout::default()
        };
        let outcome = match method {
            VerifiedMethod::Email => {
                let envelope = build_channel_verification_email(code);
                self.send_email(destination, envelope, &about, None).await
            }
            VerifiedMethod::Sms => {
                let translator = ServerTranslator::plain(Some(&self.language_of(user_id).await));
                let text = build_channel_verification_sms(translator, code);
                self.send_sms(destination, &text, &about).await
            }
            VerifiedMethod::IncomingCallNumber => {
                let translator = ServerTranslator::plain(Some(&self.language_of(user_id).await));
                let text = build_incoming_call_number_verification_sms(translator, code);
                self.send_sms(destination, &text, &about).await
            }
            VerifiedMethod::Call => {
                let words = CallWords {
                    language: &self.language_of(user_id).await,
                    write: &|translator, _| build_channel_verification_call(translator, code),
                };
                self.make_call_in_their_language(destination, &words, &about)
                    .await
            }
            VerifiedMethod::WhatsApp => {
                let wa = build_whatsapp_verification_code(code);
                self.send_whatsapp(
                    destination,
                    &wa.template_key,
                    &wa.language_code,
                    &wa.body_template,
                    &wa.ordered_param_names,
                    &wa.variables,
                    &wa.preview_text,
                    &about,
                )
                .await
            }
        };
        if outcome.sent {
            Ok(())
        } else {
            Err(outcome.status_message)
        }
    }

    /// The language `user_id` reads OneUptime in; English when that cannot be read.
    async fn language_of(&self, user_id: Option<Uuid>) -> String {
        let chosen = match user_id {
            Some(user_id) => load_user_language(self.pool(), user_id).await,
            None => None,
        };
        chosen.unwrap_or_else(|| DEFAULT_LANGUAGE.to_owned())
    }
}
