//! The email of an invitation to a project (`InviteMember.hbs`; Node's
//! `TeamMemberService.buildInvitationEmail`, `InvitationInviter` and `InvitationEmailWords`).
//!
//! It names who invites, so that its reader finds a name they know, and asks for the one thing
//! they have to do: create their account, sign in, or sign in with their organization's single
//! sign-on. It is written in the language its reader picked, else in the inviter's. The
//! project's Email Log, which its members read, keeps the subject in the inviter's language
//! whoever is invited: in the reader's it would say that the address had an account already.

use ou_i18n::{to_supported_language, ServerTranslator, DEFAULT_LANGUAGE};
use serde_json::{json, Map};

use crate::email_address::to_email;
use crate::email_preheader;
use crate::email_service::{EmailSendError, EmailSendOptions, MailService, OutgoingEmail};
use crate::email_templates::EmailEnvelope;

/// The most characters of an inviter's name (`MAX_INVITER_NAME_LENGTH`).
const MAX_INVITER_NAME_LENGTH: usize = 100;

/// Who invites somebody, as the invitation names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationInviter {
    /// Empty while they have none.
    name: String,
    email: String,
    language: Option<&'static str>,
}

impl InvitationInviter {
    /// The person of this name and address, who picked `language`; nobody without an address.
    pub fn new(name: &str, email: &str, language: Option<&str>) -> Option<Self> {
        let email = email.trim();
        (!email.is_empty()).then(|| Self {
            name: on_one_line(name),
            email: email.to_string(),
            language: language.and_then(to_supported_language),
        })
    }

    /// "Ada Walker", or the address of somebody without a name.
    fn name(&self) -> &str {
        if self.name.is_empty() {
            &self.email
        } else {
            &self.name
        }
    }

    /// "Ada Walker (ada@example.com)": a name the reader knows, and an address to check it by.
    fn label(&self) -> String {
        if self.name.is_empty() {
            self.email.clone()
        } else {
            format!("{} ({})", self.name, self.email)
        }
    }
}

/// A name as a subject, which is a mail header, and a sentence may carry it: on one line, with
/// no control characters.
fn on_one_line(name: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect();
    let line: String = words
        .join(" ")
        .chars()
        .take(MAX_INVITER_NAME_LENGTH)
        .collect();
    line.trim_end().to_string()
}

/// What an invitation asks its reader to do, and the link they do it with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvitationAction<'a> {
    /// Create their account: nobody has signed up to it yet.
    CreateAccount(&'a str),
    /// Sign in.
    SignIn(&'a str),
    /// Sign in with single sign-on: it manages their sign-in once they are in the project.
    SignInWithSso(&'a str),
}

/// An invitation to a project.
#[derive(Debug, Clone)]
pub struct TeamInvitationEmail<'a> {
    pub to_email: &'a str,
    pub project_name: &'a str,
    /// Nobody, for an invitation an API key, a workflow or OneUptime itself makes.
    pub inviter: Option<&'a InvitationInviter>,
    /// The language its reader picked.
    pub language: Option<&'a str>,
    /// Accepted for them as it was made: they were added, and have nothing to accept.
    pub is_accepted: bool,
    pub action: InvitationAction<'a>,
    pub home_url: &'a str,
    /// Whether this is somebody's own server. A reply goes to the inviter there: OneUptime's
    /// support cannot help with it.
    pub is_self_hosted: bool,
}

impl TeamInvitationEmail<'_> {
    /// Who sent it and where to, in `language` (`getInvitationSubject`).
    fn subject(&self, language: Option<&str>) -> String {
        let translator = ServerTranslator::for_reader(language);
        let project = ("project", self.project_name);
        match (self.inviter, self.is_accepted) {
            (Some(inviter), false) => translator.translate_template(
                "{{inviter}} invited you to {{project}}",
                &[("inviter", inviter.name()), project],
            ),
            (Some(inviter), true) => translator.translate_template(
                "{{inviter}} added you to {{project}}",
                &[("inviter", inviter.name()), project],
            ),
            (None, false) => {
                translator.translate_template("You have been invited to {{project}}", &[project])
            }
            (None, true) => {
                translator.translate_template("You have been added to {{project}}", &[project])
            }
        }
    }

    /// The email as the mail service takes it.
    fn outgoing(&self) -> Result<OutgoingEmail, EmailSendError> {
        let inviters_language = self.inviter.and_then(|inviter| inviter.language);
        let language = self
            .language
            .and_then(to_supported_language)
            .or(inviters_language);
        let subject = self.subject(language);
        let is = |value: bool| json!(value.to_string());
        let mut vars = Map::from_iter([
            (
                "preheader".to_string(),
                json!(email_preheader::build([Some(subject.as_str())])),
            ),
            ("projectName".to_string(), json!(self.project_name)),
            ("homeUrl".to_string(), json!(self.home_url)),
            ("isInvitationAccepted".to_string(), is(self.is_accepted)),
            (
                "isNewUser".to_string(),
                is(matches!(self.action, InvitationAction::CreateAccount(_))),
            ),
            (
                "isSsoSignIn".to_string(),
                is(matches!(self.action, InvitationAction::SignInWithSso(_))),
            ),
        ]);
        let (link_name, link) = match self.action {
            InvitationAction::CreateAccount(link) => ("registerLink", link),
            InvitationAction::SignIn(link) => ("signInLink", link),
            InvitationAction::SignInWithSso(link) => ("ssoSignInLink", link),
        };
        vars.insert(link_name.to_string(), json!(link));
        if let Some(inviter) = self.inviter {
            vars.insert("inviterLabel".to_string(), json!(inviter.label()));
            vars.insert("inviterName".to_string(), json!(inviter.name()));
        }
        let replies_to = self.inviter.filter(|_| self.is_self_hosted);
        Ok(OutgoingEmail {
            to_email: to_email(self.to_email).map_err(EmailSendError::BadData)?,
            envelope: EmailEnvelope {
                subject,
                is_subject_literal: true,
                template_type: Some("InviteMember.hbs".to_string()),
                vars,
                language: language
                    .filter(|language| *language != DEFAULT_LANGUAGE)
                    .map(str::to_string),
                ..EmailEnvelope::default()
            },
            project_log_subject: Some(self.subject(inviters_language)),
            reply_to_email: replies_to.map(|inviter| inviter.email.clone()),
            ..OutgoingEmail::default()
        })
    }
}

/// Sends an invitation to a project.
pub async fn send_team_member_invitation(
    mail: &MailService,
    invitation: &TeamInvitationEmail<'_>,
    options: &EmailSendOptions,
) -> Result<(), EmailSendError> {
    mail.send(&invitation.outgoing()?, options).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::email_templates::{render_email, EmailRenderSettings};

    const REGISTER: &str = "https://oneuptime.example.com/accounts/register";
    const SIGN_IN: &str = "https://oneuptime.example.com/accounts";
    const SSO: &str = "https://oneuptime.example.com/accounts/sso";

    fn ada(language: Option<&str>) -> Option<InvitationInviter> {
        InvitationInviter::new("Ada  Walker\r\n", " ada@example.com ", language)
    }

    fn invitation<'a>(
        inviter: Option<&'a InvitationInviter>,
        action: InvitationAction<'a>,
    ) -> TeamInvitationEmail<'a> {
        TeamInvitationEmail {
            to_email: "grace@example.com",
            project_name: "Walk Co",
            inviter,
            language: None,
            is_accepted: false,
            action,
            home_url: "https://oneuptime.example.com",
            is_self_hosted: true,
        }
    }

    #[test]
    fn an_invitation_asks_for_what_its_reader_has_to_do() -> Result<(), EmailSendError> {
        const BUTTONS: [&str; 3] = [
            "Create Your Account",
            "Sign In to OneUptime",
            "Sign In with SSO",
        ];
        let no_password = "so there is no password to create.";
        let ada = ada(None);
        for (action, link, asked, told) in [
            (
                InvitationAction::CreateAccount(REGISTER),
                REGISTER,
                "Create your account to get started.",
                "your access is already waiting for you.",
            ),
            (
                InvitationAction::SignIn(SIGN_IN),
                SIGN_IN,
                "Sign in to view and manage your invitations.",
                "there is nothing for you to accept.",
            ),
            (
                InvitationAction::SignInWithSso(SSO),
                SSO,
                no_password,
                no_password,
            ),
        ] {
            let button = match action {
                InvitationAction::CreateAccount(_) => BUTTONS[0],
                InvitationAction::SignIn(_) => BUTTONS[1],
                InvitationAction::SignInWithSso(_) => BUTTONS[2],
            };
            for (is_accepted, words, by_ada) in [
                (false, asked, "invited you to join Walk Co on OneUptime."),
                (true, told, "added you to Walk Co on OneUptime."),
            ] {
                let email = TeamInvitationEmail {
                    is_accepted,
                    ..invitation(ada.as_ref(), action)
                };
                let envelope = email.outgoing()?.envelope;
                let html = render_email(&envelope, &EmailRenderSettings::default(), false)?.body;
                let by_ada = format!("Ada Walker (ada@example.com) {by_ada}");
                let href = format!("href=\"{link}\"");
                for expected in [words, by_ada.as_str(), href.as_str()] {
                    assert!(html.contains(expected), "{action:?} {expected}: {html}");
                }
                for shown in BUTTONS {
                    assert_eq!(html.contains(shown), shown == button, "{action:?} {shown}");
                }
            }
        }
        Ok(())
    }

    /// Its last line says where to get help. Whoever was added is not told that they were invited.
    #[test]
    fn whoever_was_added_asks_who_added_them_for_help() -> Result<(), EmailSendError> {
        let ada = ada(None);
        let with_an_address = EmailRenderSettings {
            server_support_email: Some("help@example.com".to_string()),
            ..EmailRenderSettings::default()
        };
        for (settings, or) in [
            (
                EmailRenderSettings::default(),
                "or your server&#x27;s admin.",
            ),
            (
                with_an_address,
                "or write to <a href=\"mailto:help@example.com\"",
            ),
        ] {
            for (is_accepted, who) in [(false, "who invited you"), (true, "who added you")] {
                let email = TeamInvitationEmail {
                    is_accepted,
                    ..invitation(ada.as_ref(), InvitationAction::SignIn(SIGN_IN))
                };
                let html = render_email(&email.outgoing()?.envelope, &settings, false)?.body;
                let line = format!("Need help? Ask Ada Walker, {who}, {or}");
                assert!(html.contains(&line), "{line} {html}");
                assert_eq!(html.contains("invited you"), !is_accepted, "{html}");
            }
        }
        Ok(())
    }

    #[test]
    fn the_subject_says_who_invites_in_the_language_of_its_reader() -> Result<(), EmailSendError> {
        let nameless = InvitationInviter::new("", "ada@example.com", None);
        let (ada_in_english, ada_in_french) = (ada(None), ada(Some("fr")));
        for (inviter, is_accepted, language, subject, logged, written_in) in [
            (
                &None,
                false,
                None,
                "You have been invited to Walk Co",
                "You have been invited to Walk Co",
                None,
            ),
            (
                &None,
                true,
                None,
                "You have been added to Walk Co",
                "You have been added to Walk Co",
                None,
            ),
            (
                &nameless,
                false,
                None,
                "ada@example.com invited you to Walk Co",
                "ada@example.com invited you to Walk Co",
                None,
            ),
            (
                &ada_in_english,
                true,
                None,
                "Ada Walker added you to Walk Co",
                "Ada Walker added you to Walk Co",
                None,
            ),
            // Its own reader's before the inviter's: the project's log keeps the inviter's.
            (
                &ada_in_french,
                false,
                Some("de-AT"),
                "Ada Walker hat Sie zu Walk Co eingeladen",
                "Ada Walker vous a invité à rejoindre Walk Co",
                Some("de"),
            ),
            (
                &ada_in_french,
                false,
                None,
                "Ada Walker vous a invité à rejoindre Walk Co",
                "Ada Walker vous a invité à rejoindre Walk Co",
                Some("fr"),
            ),
            // English is a choice of its own.
            (
                &ada_in_french,
                false,
                Some("en"),
                "Ada Walker invited you to Walk Co",
                "Ada Walker vous a invité à rejoindre Walk Co",
                None,
            ),
        ] {
            let email = TeamInvitationEmail {
                is_accepted,
                language,
                ..invitation(inviter.as_ref(), InvitationAction::SignIn(SIGN_IN))
            }
            .outgoing()?;
            assert_eq!(email.envelope.subject, subject);
            assert_eq!(email.envelope.vars.get("preheader"), Some(&json!(subject)));
            assert_eq!(email.project_log_subject.as_deref(), Some(logged));
            assert_eq!(email.envelope.language.as_deref(), written_in, "{subject}");
        }
        Ok(())
    }

    #[test]
    fn a_reply_goes_to_the_inviter_on_a_server_of_their_own() -> Result<(), EmailSendError> {
        let ada = ada(None);
        for (inviter, is_self_hosted, reply_to) in [
            (ada.as_ref(), true, Some("ada@example.com")),
            (ada.as_ref(), false, None),
            (None, true, None),
        ] {
            let email = TeamInvitationEmail {
                is_self_hosted,
                ..invitation(inviter, InvitationAction::SignIn(SIGN_IN))
            };
            assert_eq!(email.outgoing()?.reply_to_email.as_deref(), reply_to);
        }
        Ok(())
    }

    #[test]
    fn a_name_goes_on_one_line() {
        assert_eq!(
            on_one_line(" Ada\r\nBcc: Walker\u{2028}\u{7}\tCo "),
            "Ada Bcc: Walker Co"
        );
        assert_eq!(on_one_line(&"é".repeat(150)), "é".repeat(100));
        assert_eq!(InvitationInviter::new("Ada", "  ", None), None);
    }
}
