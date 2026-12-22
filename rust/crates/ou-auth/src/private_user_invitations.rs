//! The invitation a private user of a status page, a dashboard or a form is emailed when the
//! team adds them (the [`PrivateUserInvitations`] the private users' hooks ask; Node's
//! `StatusPagePrivateUserService` and `PrivateUserServiceBase`), sent as the identity routes
//! send a private user's links: from the resource's public address, and for a status page from
//! its own SMTP server, with its logo.
//!
//! - A status page emails one address once an hour at most (`InvitationEmailWindow`, #10259):
//!   a SCIM create-delete-create loop makes the private user each time, but mails them once.
//! - Each invitation is counted in the resource's project for its address, and on the count of
//!   every project's invitations to the address together (`assertTeamMaySend`, #10179): past
//!   the project's limit the create is refused with 429 before anything is written, and past
//!   the cap with a 503 that names nobody else's invitations.
//! - The link sets the user's first password, good for a day: the same link a password reset
//!   sends. Its token is only ever mailed; the hooks store its hash.

use crate::account_mail::StatusPageEmailDelivery;
use crate::account_mail::{AccountMailer, ExtendedAccountMail, ExtendedAccountMailKind};
use crate::invitation_email_window::{
    InvitationEmailWindow, InvitationEmailWindowClaim, DEFAULT_INVITATION_EMAIL_WINDOW_SECONDS,
};
use crate::message_limits::{InvitationPermit, MessageLimits};
use crate::passkeys::ChallengeStore;
use crate::store::{IdentityStore, PrivateResourceKind};
use crate::AuthError;
use async_trait::async_trait;
use ou_db_pg::private_user_invitations::{
    InvitationCount, InvitationDecision, PrivateUserInvitation, PrivateUserInvitations,
    PrivateUserResource,
};
use ou_db_pg::DbError;
use std::sync::Arc;

/// The private users' invitations, counted in `limits` and sent through `mailer`.
pub struct IdentityPrivateUserInvitations {
    store: Arc<dyn IdentityStore>,
    challenges: Arc<dyn ChallengeStore>,
    mailer: Arc<dyn AccountMailer>,
    limits: Arc<MessageLimits>,
}

impl std::fmt::Debug for IdentityPrivateUserInvitations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IdentityPrivateUserInvitations")
    }
}

/// What an invitation was counted under: the project's and the cap's counts, and the status
/// page's window it opened.
struct Counted {
    permit: InvitationPermit,
    window: Option<InvitationEmailWindowClaim>,
}

impl IdentityPrivateUserInvitations {
    /// Invitations read from `store`, their windows kept in `challenges`, sent through `mailer`
    /// and counted in `limits`.
    pub fn new(
        store: Arc<dyn IdentityStore>,
        challenges: Arc<dyn ChallengeStore>,
        mailer: Arc<dyn AccountMailer>,
        limits: Arc<MessageLimits>,
    ) -> Self {
        Self {
            store,
            challenges,
            mailer,
            limits,
        }
    }
}

/// The resource as the identity routes name it.
const fn resource_kind(resource: PrivateUserResource) -> PrivateResourceKind {
    match resource {
        PrivateUserResource::StatusPage => PrivateResourceKind::StatusPage,
        PrivateUserResource::Dashboard => PrivateResourceKind::Dashboard,
        PrivateUserResource::Form => PrivateResourceKind::Form,
    }
}

/// A refusal of the counts, as the create answers it.
fn refused(error: AuthError) -> DbError {
    match error {
        AuthError::Thrown { error, .. } => refused(*error),
        AuthError::TooManyRequests(message) => DbError::TooManyRequests(message),
        AuthError::ServiceUnavailable(message) => DbError::ServiceUnavailable(message),
        other => DbError::BadData(other.to_string()),
    }
}

/// `encodeURIComponent`: what a form's link carries its token in.
fn encode_uri_component(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => encoded.push(char::from(byte)),
            other => encoded.push_str(&format!("%{other:02X}")),
        }
    }
    encoded
}

/// Where the invitation's link takes the private user to choose a password, on the resource's
/// own public address (`getResetPasswordUrl`): a status page's or a dashboard's
/// `/reset-password/<token>`, a form's address with the token in its query, as a form's custom
/// domain answers its root alone.
pub fn invitation_link(kind: PrivateUserResource, public_url: &str, token: &str) -> String {
    match kind {
        PrivateUserResource::StatusPage | PrivateUserResource::Dashboard => {
            format!(
                "{}/reset-password/{token}",
                public_url.trim_end_matches('/')
            )
        }
        PrivateUserResource::Form => {
            let separator = if public_url.contains('?') { '&' } else { '?' };
            format!(
                "{public_url}{separator}resetPasswordToken={}",
                encode_uri_component(token)
            )
        }
    }
}

#[async_trait]
impl PrivateUserInvitations for IdentityPrivateUserInvitations {
    async fn decide(
        &self,
        kind: PrivateUserResource,
        project_id: &str,
        resource_id: &str,
        email: &str,
    ) -> Result<InvitationDecision, DbError> {
        // One invitation email per status page and address an hour (#10259).
        let window = if kind == PrivateUserResource::StatusPage {
            let claim = InvitationEmailWindow::claim_for_status_page(
                &*self.challenges,
                resource_id,
                email,
                DEFAULT_INVITATION_EMAIL_WINDOW_SECONDS,
            )
            .await;
            if !claim.is_claimed {
                return Ok(InvitationDecision::AlreadySent);
            }
            Some(claim)
        } else {
            None
        };
        match self
            .limits
            .assert_project_may_invite(project_id, email)
            .await
        {
            Ok(permit) => Ok(InvitationDecision::Send(InvitationCount(Box::new(
                Counted { permit, window },
            )))),
            Err(error) => {
                if let Some(mut window) = window {
                    window.release(&*self.challenges).await;
                }
                Err(refused(error))
            }
        }
    }

    async fn give_back(
        &self,
        _kind: PrivateUserResource,
        _resource_id: &str,
        count: InvitationCount,
    ) {
        let Ok(counted) = count.0.downcast::<Counted>() else {
            return;
        };
        let Counted { permit, window } = *counted;
        self.limits.give_back_invitation(permit).await;
        if let Some(mut window) = window {
            window.release(&*self.challenges).await;
        }
    }

    async fn send(&self, invitation: PrivateUserInvitation) {
        let kind = resource_kind(invitation.kind);
        let details = match self
            .store
            .find_private_resource_details(kind, &invitation.resource_id)
            .await
        {
            Ok(Some(details)) => details,
            Ok(None) => return,
            Err(error) => {
                tracing::error!(%error, "A private user's invitation was not sent: its resource could not be read.");
                return;
            }
        };
        let resource = &details.config;
        let name = match (invitation.kind, resource.name.trim()) {
            (PrivateUserResource::Dashboard, "") => "Dashboard".to_string(),
            (PrivateUserResource::Form, "") => "Form".to_string(),
            (_, name) => name.to_string(),
        };
        let mail_kind = match invitation.kind {
            PrivateUserResource::StatusPage => ExtendedAccountMailKind::StatusPageInvitation,
            PrivateUserResource::Dashboard | PrivateUserResource::Form => {
                ExtendedAccountMailKind::PrivateUserInvitation
            }
        };
        let status_page_delivery =
            (invitation.kind == PrivateUserResource::StatusPage).then(|| StatusPageEmailDelivery {
                status_page_id: resource.resource_id.clone(),
                logo_url: details.logo_url.clone(),
                smtp_config_id: details.smtp_config_id.clone(),
            });
        self.mailer
            .send_extended(ExtendedAccountMail {
                kind: mail_kind,
                to: invitation.email,
                subject: format!("You have been invited to {name}"),
                link: Some(invitation_link(
                    invitation.kind,
                    &resource.public_url,
                    &invitation.token,
                )),
                home_url: Some(resource.public_url.clone()),
                resource_name: Some(name),
                project_id: Some(resource.project_id.clone()),
                origin: None,
                status_page_delivery,
                sso_projects: Vec::new(),
                has_more_sso_projects: false,
            })
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message_limits::{invitation_refusal, INVITATION_NOT_NOW_MESSAGE};

    /// The invitation's link is the one a password reset sends: on a status page's or a
    /// dashboard's address, `/reset-password/<token>`; on a form's, the token in its query.
    #[test]
    fn an_invitations_link_is_the_resources_reset_link() {
        assert_eq!(
            invitation_link(
                PrivateUserResource::StatusPage,
                "https://status.acme.test/",
                "tok-1"
            ),
            "https://status.acme.test/reset-password/tok-1"
        );
        assert_eq!(
            invitation_link(
                PrivateUserResource::Dashboard,
                "https://oneuptime.test/public-dashboard/d-1",
                "tok-2"
            ),
            "https://oneuptime.test/public-dashboard/d-1/reset-password/tok-2"
        );
        assert_eq!(
            invitation_link(
                PrivateUserResource::Form,
                "https://oneuptime.test/accounts/form/key?x=1",
                "a b"
            ),
            "https://oneuptime.test/accounts/form/key?x=1&resetPasswordToken=a%20b"
        );
    }

    /// A project sends one address ten invitations an hour (`INVITATIONS_PER_CONTACT_IN_PROJECT`);
    /// a count given back frees its place, and the eleventh is refused with 429 in Node's words.
    /// Every project's invitations to the address together stop at fifty
    /// (`INVITATIONS_PER_CONTACT`), refused as "not now" (503), naming nobody else's.
    #[tokio::test]
    async fn invitations_to_an_address_are_counted_in_their_project_and_capped_together() {
        let limits = MessageLimits::default();
        let mut permits = Vec::new();
        for _ in 0..10 {
            let permit = limits
                .assert_project_may_invite("project-a", "ana@acme.test")
                .await;
            assert!(permit.is_ok());
            permits.push(permit);
        }
        // A create that sent nothing gives its count back, which frees its place.
        if let Some(Ok(permit)) = permits.pop() {
            limits.give_back_invitation(permit).await;
        }
        assert!(limits
            .assert_project_may_invite("project-a", "ana@acme.test")
            .await
            .is_ok());
        let refused = limits
            .assert_project_may_invite("project-a", "Ana@Acme.test")
            .await;
        assert!(
            matches!(&refused, Err(AuthError::Thrown { error, .. })
                if error.to_string() == invitation_refusal("Ana@Acme.test")
                    && matches!(**error, AuthError::TooManyRequests(_))),
            "{refused:?}"
        );

        // Forty more from other projects reach the cap of fifty; the next is "not now".
        for project in 0..40 {
            assert!(limits
                .assert_project_may_invite(&format!("project-{project}"), "ana@acme.test")
                .await
                .is_ok());
        }
        let capped = limits
            .assert_project_may_invite("project-z", "ana@acme.test")
            .await;
        assert!(
            matches!(&capped, Err(AuthError::Thrown { error, .. })
                if error.to_string() == INVITATION_NOT_NOW_MESSAGE
                    && matches!(**error, AuthError::ServiceUnavailable(_))),
            "{capped:?}"
        );
    }
}
