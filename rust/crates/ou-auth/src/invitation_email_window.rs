//! One invitation email per project/person or status-page/email per window
//! (`InvitationEmailWindow.ts`, #13939).
//!
//! Uses atomic `set_nx` on [`ChallengeStore`] so concurrent SCIM / team-invite
//! loops send at most one invitation email per window (default 3600s), failing
//! open if the cache cannot be reached so nobody is left without an invitation.

use crate::message_limits::mailbox;
use crate::passkeys::ChallengeStore;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::time::Duration;

/// Key prefix for project invitation email windows (`KEY_PREFIX`).
pub const INVITATION_EMAIL_WINDOW_PREFIX: &str = "invitation-email-window:";

/// Key prefix for status page private user invitation email windows
/// (`STATUS_PAGE_KEY_PREFIX`).
pub const STATUS_PAGE_INVITATION_EMAIL_WINDOW_PREFIX: &str = "status-page-invitation-email-window:";

/// Default window duration in seconds (matches `PublicMessageRateLimit`'s
/// contact window of 1 hour).
pub const DEFAULT_INVITATION_EMAIL_WINDOW_SECONDS: u64 = 3600;

/// Result of attempting to open an invitation email window
/// (`InvitationEmailWindowClaim`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationEmailWindowClaim {
    /// `true` when this call opened the window (or when the cache was
    /// unreachable, failing open), meaning the invitation email should be sent.
    /// `false` when an invitation email was already sent within this window.
    pub is_claimed: bool,
    /// Key opened by this claim, if any (`None` when not claimed or fail-open).
    opened_key: Option<String>,
}

impl InvitationEmailWindowClaim {
    /// Releases the window opened by this claim (e.g. if sending failed before
    /// anything went out), allowing the next invitation to email immediately.
    /// Never fails; calling twice is a no-op.
    pub async fn release(&mut self, store: &dyn ChallengeStore) {
        if let Some(key) = self.opened_key.take() {
            if let Err(error) = store.take(&key).await {
                tracing::warn!(%error, "InvitationEmailWindow: could not release window.");
            }
        }
    }
}

/// Deduplicates invitation emails per `(projectId, userId)` or
/// `(statusPageId, canonicalEmail)` window (`InvitationEmailWindow`).
#[derive(Debug, Clone, Copy)]
pub struct InvitationEmailWindow;

impl InvitationEmailWindow {
    /// Key of one project's window for one user (`invitation-email-window:<projectId>:<userId>`).
    pub fn key(project_id: &str, user_id: &str) -> String {
        format!(
            "{INVITATION_EMAIL_WINDOW_PREFIX}{}:{}",
            project_id.trim().to_ascii_lowercase(),
            user_id.trim().to_ascii_lowercase()
        )
    }

    /// Key of one status page's window for one private user email
    /// (`status-page-invitation-email-window:<statusPageId>:<sha256(canonicalEmail)>`).
    pub fn status_page_key(status_page_id: &str, email: &str) -> String {
        let canonical = mailbox(email).unwrap_or_else(|_| email.trim().to_ascii_lowercase());
        let digest = Sha256::digest(canonical.as_bytes());
        let mut hex = String::with_capacity(digest.len() * 2);
        for byte in digest {
            let _ = write!(&mut hex, "{byte:02x}");
        }
        format!(
            "{STATUS_PAGE_INVITATION_EMAIL_WINDOW_PREFIX}{}:{hex}",
            status_page_id.trim().to_ascii_lowercase()
        )
    }

    /// Opens a project invitation window for `(project_id, user_id)`.
    pub async fn claim(
        store: &dyn ChallengeStore,
        project_id: &str,
        user_id: &str,
        window_seconds: u64,
    ) -> InvitationEmailWindowClaim {
        Self::claim_key(store, Self::key(project_id, user_id), window_seconds).await
    }

    /// Opens a status page invitation window for `(status_page_id, email)`.
    pub async fn claim_for_status_page(
        store: &dyn ChallengeStore,
        status_page_id: &str,
        email: &str,
        window_seconds: u64,
    ) -> InvitationEmailWindowClaim {
        Self::claim_key(
            store,
            Self::status_page_key(status_page_id, email),
            window_seconds,
        )
        .await
    }

    /// Restarts a project invitation window from now (e.g. on Resend Invitation).
    pub async fn renew(
        store: &dyn ChallengeStore,
        project_id: &str,
        user_id: &str,
        window_seconds: u64,
    ) {
        Self::renew_key(store, &Self::key(project_id, user_id), window_seconds).await;
    }

    /// Restarts a status page invitation window from now.
    pub async fn renew_for_status_page(
        store: &dyn ChallengeStore,
        status_page_id: &str,
        email: &str,
        window_seconds: u64,
    ) {
        Self::renew_key(
            store,
            &Self::status_page_key(status_page_id, email),
            window_seconds,
        )
        .await;
    }

    /// Ends project invitation windows early (e.g. when the person accepts or
    /// declines an invitation).
    pub async fn end(store: &dyn ChallengeStore, project_id: &str, user_ids: &[&str]) {
        for user_id in user_ids {
            let key = Self::key(project_id, user_id);
            if let Err(error) = store.take(&key).await {
                tracing::warn!(%error, "InvitationEmailWindow: could not end window.");
            }
        }
    }

    /// Ends a status page private user's invitation window early (on sign-in,
    /// password reset / claiming the invitation, or self-removal).
    pub async fn end_for_status_page(
        store: &dyn ChallengeStore,
        status_page_id: &str,
        email: &str,
    ) {
        let key = Self::status_page_key(status_page_id, email);
        if let Err(error) = store.take(&key).await {
            tracing::warn!(%error, "InvitationEmailWindow: could not end status page window.");
        }
    }

    async fn claim_key(
        store: &dyn ChallengeStore,
        key: String,
        window_seconds: u64,
    ) -> InvitationEmailWindowClaim {
        let ttl = Duration::from_secs(window_seconds.max(1));
        match store.set_nx(&key, "1".to_string(), ttl).await {
            Ok(true) => InvitationEmailWindowClaim {
                is_claimed: true,
                opened_key: Some(key),
            },
            Ok(false) => InvitationEmailWindowClaim {
                is_claimed: false,
                opened_key: None,
            },
            Err(error) => {
                tracing::warn!(%error, "InvitationEmailWindow: could not open window; failing open.");
                InvitationEmailWindowClaim {
                    is_claimed: true,
                    opened_key: None,
                }
            }
        }
    }

    async fn renew_key(store: &dyn ChallengeStore, key: &str, window_seconds: u64) {
        let ttl = Duration::from_secs(window_seconds.max(1));
        if let Err(error) = store.set(key, "1".to_string(), ttl).await {
            tracing::warn!(%error, "InvitationEmailWindow: could not renew window.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::passkeys::InMemoryChallengeStore;
    use crate::AuthError;
    use async_trait::async_trait;

    #[derive(Debug)]
    struct FailingChallengeStore;

    #[async_trait]
    impl ChallengeStore for FailingChallengeStore {
        async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), AuthError> {
            Err(AuthError::Internal("valkey down".to_string()))
        }
        async fn set_nx(
            &self,
            _key: &str,
            _value: String,
            _ttl: Duration,
        ) -> Result<bool, AuthError> {
            Err(AuthError::Internal("valkey down".to_string()))
        }
        async fn get(&self, _key: &str) -> Result<Option<String>, AuthError> {
            Err(AuthError::Internal("valkey down".to_string()))
        }
        async fn take(&self, _key: &str) -> Result<Option<String>, AuthError> {
            Err(AuthError::Internal("valkey down".to_string()))
        }
        async fn take_if_json_matches(
            &self,
            _key: &str,
            _expected: &[(&str, &str)],
        ) -> Result<Option<String>, AuthError> {
            Err(AuthError::Internal("valkey down".to_string()))
        }
        async fn take_if_equals(&self, _key: &str, _expected: &str) -> Result<bool, AuthError> {
            Err(AuthError::Internal("valkey down".to_string()))
        }
    }

    #[tokio::test]
    async fn project_window_deduplicates_releases_and_ends_early() {
        let store = InMemoryChallengeStore::new();
        let proj = "11111111-1111-4111-8111-111111111111";
        let user = "22222222-2222-4222-8222-222222222222";

        let mut first = InvitationEmailWindow::claim(&store, proj, user, 3600).await;
        assert!(first.is_claimed);
        let second = InvitationEmailWindow::claim(&store, proj, user, 3600).await;
        assert!(!second.is_claimed);

        // Releasing lets the next claim succeed.
        first.release(&store).await;
        let third = InvitationEmailWindow::claim(&store, proj, user, 3600).await;
        assert!(third.is_claimed);

        // Ending early clears the window.
        InvitationEmailWindow::end(&store, proj, &[user]).await;
        let fourth = InvitationEmailWindow::claim(&store, proj, user, 3600).await;
        assert!(fourth.is_claimed);
    }

    #[tokio::test]
    async fn status_page_window_canonicalizes_gmail_and_ends_early() {
        let store = InMemoryChallengeStore::new();
        let sp = "33333333-3333-4333-8333-333333333333";

        let first = InvitationEmailWindow::claim_for_status_page(
            &store,
            sp,
            "Ada.Lovelace+tag@GoogleMail.com",
            3600,
        )
        .await;
        assert!(first.is_claimed);
        let dup =
            InvitationEmailWindow::claim_for_status_page(&store, sp, "adalovelace@gmail.com", 3600)
                .await;
        assert!(!dup.is_claimed);

        InvitationEmailWindow::end_for_status_page(&store, sp, "ADALOVELACE@gmail.com").await;
        let after = InvitationEmailWindow::claim_for_status_page(
            &store,
            sp,
            "ada.lovelace@gmail.com",
            3600,
        )
        .await;
        assert!(after.is_claimed);

        // Renew extends/sets both project and status-page windows cleanly.
        let proj = "11111111-1111-4111-8111-111111111111";
        let user = "22222222-2222-4222-8222-222222222222";
        InvitationEmailWindow::renew(&store, proj, user, 3600).await;
        assert!(
            !InvitationEmailWindow::claim(&store, proj, user, 3600)
                .await
                .is_claimed
        );
        InvitationEmailWindow::renew_for_status_page(&store, sp, "bob@example.com", 3600).await;
        assert!(
            !InvitationEmailWindow::claim_for_status_page(&store, sp, "bob@example.com", 3600)
                .await
                .is_claimed
        );

        // Failing store fails open on claim and never errors on release/renew/end.
        let broken = FailingChallengeStore;
        let mut opened = InvitationEmailWindow::claim(
            &store,
            proj,
            "33333333-3333-4333-8333-333333333333",
            3600,
        )
        .await;
        opened.release(&broken).await;
        let fail_open = InvitationEmailWindow::claim(&broken, proj, user, 3600).await;
        assert!(fail_open.is_claimed);
        InvitationEmailWindow::renew(&broken, proj, user, 3600).await;
        InvitationEmailWindow::end(&broken, proj, &[user]).await;
        InvitationEmailWindow::end_for_status_page(&broken, sp, "bob@example.com").await;
    }
}
