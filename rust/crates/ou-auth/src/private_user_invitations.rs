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
//!
//! The address a status page's private user had is told in the same way that it was changed, in the
//! page's language (`PrivateUserEmailAddressChangedNotice`, #10156): it names only a part of the
//! new address, and holds no link, as somebody else may read the old mailbox.
//!
//! Each is a job of the queue where the mailer has one, which the hooks write together with the
//! private user or their new address.

use crate::account_mail::StatusPageEmailDelivery;
use crate::account_mail::{mask_email_address, PageAddressChangedMail};
use crate::account_mail::{AccountMailer, ExtendedAccountMail, ExtendedAccountMailKind};
use crate::invitation_email_window::{
    InvitationEmailWindow, InvitationEmailWindowClaim, DEFAULT_INVITATION_EMAIL_WINDOW_SECONDS,
};
use crate::message_limits::{write_refusal, InvitationPermit, MessageLimits};
use crate::passkeys::ChallengeStore;
use crate::request_origin::{EmailReader, RequestOriginEmailVars};
use crate::store::{IdentityStore, PrivateResourceKind};
use crate::AuthError;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::private_user_invitations::{
    InvitationCount, InvitationDecision, PrivateUserAddressChange, PrivateUserInvitation,
    PrivateUserInvitations, PrivateUserResource,
};
use ou_db_pg::DbError;
use ou_i18n::{to_supported_language, DEFAULT_LANGUAGE};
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

    /// The email of `invitation`, or `None` when its resource is gone.
    async fn invitation_mail(
        &self,
        invitation: &PrivateUserInvitation,
    ) -> Result<Option<ExtendedAccountMail>, AuthError> {
        let kind = resource_kind(invitation.kind);
        let read = self
            .store
            .find_private_resource_details(kind, &invitation.resource_id);
        let Some(details) = read.await? else {
            return Ok(None);
        };
        let resource = details.config;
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
        let link = invitation_link(invitation.kind, &resource.public_url, &invitation.token);
        let is_of_a_page = invitation.kind == PrivateUserResource::StatusPage;
        let page = StatusPageEmailDelivery {
            status_page_id: resource.resource_id,
            logo_url: details.logo_url,
            smtp_config_id: details.smtp_config_id,
        };
        Ok(Some(ExtendedAccountMail {
            kind: mail_kind,
            to: invitation.email.clone(),
            subject: format!("You have been invited to {name}"),
            link: Some(link),
            home_url: Some(resource.public_url),
            resource_name: Some(name),
            project_id: Some(resource.project_id),
            origin: None,
            status_page_delivery: is_of_a_page.then_some(page),
            sso_projects: Vec::new(),
            has_more_sso_projects: false,
            sso_provider: None,
            language: None,
        }))
    }

    /// The email that tells of `change`, or `None` when its status page is gone.
    async fn address_changed_mail(
        &self,
        change: &PrivateUserAddressChange,
    ) -> Result<Option<PageAddressChangedMail>, AuthError> {
        let kind = PrivateResourceKind::StatusPage;
        let read = self
            .store
            .find_private_resource_details(kind, &change.status_page_id);
        let Some(details) = read.await? else {
            return Ok(None);
        };
        let page = details.config;
        let language = change.language.as_deref().and_then(to_supported_language);
        let language = language.filter(|language| *language != DEFAULT_LANGUAGE);
        let reader = EmailReader {
            timezone: None,
            clock_format: None,
            language,
        };
        let changed_at = RequestOriginEmailVars::written_for(reader, None, Utc::now()).requested_at;
        Ok(Some(PageAddressChangedMail {
            to: change.previous_email.clone(),
            private_user_id: change.private_user_id.clone(),
            page_name: page.name.trim().to_string(),
            page_url: page.public_url,
            project_id: page.project_id,
            delivery: StatusPageEmailDelivery {
                status_page_id: page.resource_id,
                logo_url: details.logo_url,
                smtp_config_id: details.smtp_config_id,
            },
            masked_address: mask_email_address(&change.new_email),
            changed_by: change.changed_by,
            changed_at,
            language: language.map(str::to_string),
        }))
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
                Err(write_refusal(error))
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

    async fn job_of(
        &self,
        invitation: &PrivateUserInvitation,
    ) -> Result<Option<JobWithRecord>, DbError> {
        let mail = self
            .invitation_mail(invitation)
            .await
            .map_err(write_refusal)?;
        Ok(mail.and_then(|mail| self.mailer.job_of_extended(&mail)))
    }

    async fn send(&self, invitation: PrivateUserInvitation) {
        match self.invitation_mail(&invitation).await {
            Ok(Some(mail)) => self.mailer.send_extended(mail).await,
            Ok(None) => {}
            Err(error) => {
                tracing::error!(%error, "A private user's invitation was not sent: its resource could not be read.");
            }
        }
    }

    async fn job_of_address_change(
        &self,
        change: &PrivateUserAddressChange,
    ) -> Result<Option<JobWithRecord>, DbError> {
        let mail = self
            .address_changed_mail(change)
            .await
            .map_err(write_refusal)?;
        Ok(mail.and_then(|mail| self.mailer.job_of_page_address_changed(&mail)))
    }

    async fn tell_previous_address(&self, change: PrivateUserAddressChange) {
        match self.address_changed_mail(&change).await {
            Ok(Some(mail)) => self.mailer.send_page_address_changed(mail).await,
            Ok(None) => {}
            Err(error) => {
                let private_user_id = &change.private_user_id;
                tracing::error!(%private_user_id, %error, "A status page's private user was not told that their address was changed: the page could not be read.");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_mail::InMemoryAccountMailer;
    use crate::message_limits::{invitation_refusal, INVITATION_NOT_NOW_MESSAGE};
    use crate::passkeys::InMemoryChallengeStore;
    use crate::store::InMemoryIdentityStore;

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

    /// An invitation whose private user could not be created takes nothing from the next: that one
    /// goes out, though a status page sends an address one an hour and a project ten.
    #[tokio::test]
    async fn an_invitation_that_was_not_sent_holds_none_back() -> Result<(), String> {
        let invitations = IdentityPrivateUserInvitations::new(
            Arc::new(InMemoryIdentityStore::new()),
            Arc::new(InMemoryChallengeStore::new()),
            Arc::new(InMemoryAccountMailer::new()),
            Arc::new(MessageLimits::default()),
        );
        let page = PrivateUserResource::StatusPage;
        for nth in 1..=11 {
            let decision = invitations.decide(page, "project-a", "page-a", "ana@acme.test");
            match decision.await {
                Ok(InvitationDecision::Send(count)) => {
                    invitations.give_back(page, "page-a", count).await;
                }
                _ => return Err(format!("invitation {nth} was held back")),
            }
        }
        let sent = invitations.decide(page, "project-a", "page-a", "ana@acme.test");
        assert!(matches!(sent.await, Ok(InvitationDecision::Send(_))));
        let again = invitations.decide(page, "project-a", "page-a", "ana@acme.test");
        assert!(matches!(again.await, Ok(InvitationDecision::AlreadySent)));
        Ok(())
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
