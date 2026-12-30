//! The invitation somebody is emailed when they are added to a project (Node's
//! `TeamMemberService.buildInvitationEmail`): with the membership that adds them, and again by
//! Resend Invitation.
//!
//! What it asks for depends on their account. Nobody can sign in to one without a password, so
//! whoever has not signed up yet is sent the link that creates it, and everybody else signs in.
//! Where single sign-on manages their sign-in once they are in the project, both are offered
//! that, as neither has a password there.

use ou_auth::invitation_sso_sign_in::{
    is_managed_by_projects_once_in, mint_invitation_sso_sign_in_link, mint_registration_link,
};
use ou_auth::router::SsoManagedBy;
use ou_auth::store::{IdentityStore, UserRecord};
use ou_auth::{AuthConfig, AuthError};
use ou_notifications::email::EmailError;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{EmailSendError, EmailSendOptions, MailService};
use ou_notifications::team_invitation_email::{
    send_team_member_invitation, InvitationAction, InvitationInviter, TeamInvitationEmail,
};
use ou_wire::ExceptionCode;
use std::sync::Arc;
use std::time::Duration;

/// Who is invited to which project.
pub(crate) struct Invitation {
    pub(crate) project_id: String,
    pub(crate) user_id: String,
    /// The address the project invited.
    pub(crate) email: String,
    /// Whose request it is: nobody's for an API key, a workflow and OneUptime itself.
    pub(crate) invited_by: Option<String>,
    /// Accepted for them as it was made.
    pub(crate) is_accepted: bool,
}

/// Why an invitation was not sent.
#[derive(Debug, thiserror::Error)]
pub(crate) enum InvitationNotSent {
    #[error("the project or the invited account is gone")]
    Gone,
    #[error(transparent)]
    NotRead(#[from] AuthError),
    #[error(transparent)]
    Refused(#[from] EmailSendError),
}

impl InvitationNotSent {
    /// The mail server was given all of it and did not answer: it may have gone.
    pub(crate) fn may_have_gone(&self) -> bool {
        matches!(
            self,
            Self::Refused(EmailSendError::Mail(EmailError::Unanswered(_)))
        )
    }

    /// What the mail server or a setting says against it, for whoever sends it. A fault of this
    /// server is only in its log.
    pub(crate) fn reason(&self) -> Option<String> {
        let Self::Refused(error) = self else {
            return None;
        };
        let is_said = matches!(error, EmailSendError::Mail(EmailError::Smtp { .. }))
            || matches!(
                error.exception_code(),
                Some(ExceptionCode::BadDataException | ExceptionCode::ForbiddenException)
            );
        is_said.then(|| error.to_string())
    }
}

/// What sends invitations: the accounts they are written from, and the server they lead to.
pub(crate) struct InvitationMailer {
    pub(crate) mail: Arc<MailService>,
    pub(crate) accounts: Arc<dyn IdentityStore>,
    pub(crate) server: AuthConfig,
    /// How long the mail server is waited for, where somebody waits with it.
    pub(crate) timeout: Option<Duration>,
}

impl InvitationMailer {
    /// Writes `invitation` and hands it to the mail server.
    pub(crate) async fn send(&self, invitation: &Invitation) -> Result<(), InvitationNotSent> {
        let project = self
            .accounts
            .find_project_name(&invitation.project_id)
            .await?;
        let invitee = self.accounts.find_user_by_id(&invitation.user_id).await?;
        let (Some(project_name), Some(invitee)) = (project, invitee) else {
            return Err(InvitationNotSent::Gone);
        };
        let inviter = self.inviter(invitation).await;
        let has_signed_up = !invitee.password_hash.is_empty();
        let managed_by = self.managed_by(&invitee, &invitation.project_id).await;
        let link = if has_signed_up {
            self.sign_in_link(invitation, managed_by.as_ref()).await?
        } else {
            let (user_id, email) = (&invitation.user_id, &invitation.email);
            mint_registration_link(self.accounts.as_ref(), &self.server, user_id, email).await?
        };
        let email = TeamInvitationEmail {
            to_email: &invitation.email,
            project_name: &project_name,
            inviter: inviter.as_ref(),
            language: invitee.language.as_deref(),
            is_accepted: invitation.is_accepted,
            action: match (managed_by, has_signed_up) {
                (Some(_), _) => InvitationAction::SignInWithSso(&link),
                (None, true) => InvitationAction::SignIn(&link),
                (None, false) => InvitationAction::CreateAccount(&link),
            },
            home_url: &self.server.server_address(),
            is_self_hosted: !self.server.is_billing_enabled,
        };
        let options = EmailSendOptions {
            project_id: Some(invitation.project_id.clone()),
            timeout: self.timeout,
            about: EmailAbout {
                user_id: Some(invitation.user_id.clone()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        Ok(send_team_member_invitation(&self.mail, &email, &options).await?)
    }

    /// Who invites, as the email names them: nobody where nobody asked for it, or somebody
    /// invites themselves. The invitation goes without a name that cannot be read.
    async fn inviter(&self, invitation: &Invitation) -> Option<InvitationInviter> {
        let id = invitation
            .invited_by
            .as_deref()
            .filter(|id| !id.eq_ignore_ascii_case(&invitation.user_id))?;
        match self.accounts.find_user_by_id(id).await {
            Ok(person) => person.and_then(|person| {
                InvitationInviter::new(&person.name, &person.email, person.language.as_deref())
            }),
            Err(error) => {
                tracing::warn!(user_id = %id, %error, "an invitation does not name who made it: their account could not be read");
                None
            }
        }
    }

    /// Whose single sign-on manages the sign-in of `invitee` once they are in the project
    /// (`SsoManagedSignIn.getManagedByOnceIn`). A rule that cannot be read counts as none: the
    /// invitation asks for what it asks of everybody else.
    async fn managed_by(&self, invitee: &UserRecord, project_id: &str) -> Option<SsoManagedBy> {
        self.read_managed_by(invitee, project_id)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%project_id, %error, "an invitation does not offer single sign-on: whether it manages the sign-in could not be read");
                None
            })
    }

    async fn read_managed_by(
        &self,
        invitee: &UserRecord,
        project_id: &str,
    ) -> Result<Option<SsoManagedBy>, AuthError> {
        if invitee.is_master_admin {
            return Ok(None);
        }
        let accounts = self.accounts.as_ref();
        if accounts.get_global_settings().await?.is_sso_required {
            return Ok(Some(SsoManagedBy::Server));
        }
        let waiting = accounts.find_pending_invitations(&invitee.email).await?;
        let is_managed =
            is_managed_by_projects_once_in(accounts, invitee, &waiting, project_id).await?;
        Ok(is_managed.then(|| SsoManagedBy::Projects(vec![project_id.to_string()])))
    }

    /// Where somebody who has signed up signs in (`getSignedUpSsoSignInLink`). A project's
    /// single sign-on has a page of its own, which lists its providers whatever the domain of
    /// their address. On OneUptime's cloud a provider signs somebody in only once their mailbox
    /// has confirmed it, so the link of an invitation that waits for them confirms it as well.
    async fn sign_in_link(
        &self,
        invitation: &Invitation,
        managed_by: Option<&SsoManagedBy>,
    ) -> Result<String, AuthError> {
        let accounts_page = format!("{}/accounts", self.server.server_address());
        let project_id = &invitation.project_id;
        Ok(match managed_by {
            None => accounts_page,
            Some(SsoManagedBy::Server) => format!("{accounts_page}/sso"),
            Some(SsoManagedBy::Projects(_))
                if self.server.is_billing_enabled && !invitation.is_accepted =>
            {
                mint_invitation_sso_sign_in_link(
                    self.accounts.as_ref(),
                    &self.server,
                    &invitation.user_id,
                    &invitation.email,
                    project_id,
                )
                .await?
            }
            Some(SsoManagedBy::Projects(_)) => format!("{accounts_page}/sso/{project_id}"),
        })
    }
}
