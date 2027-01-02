//! What the audit log is told of people's sessions (Node's `Types/AuditLog/AuditLogSessionEvent`
//! and `AuditLogStatusPageSession`): who signed in, how and from where, and how each session
//! ended. Core hands the events to the audit log recorder
//! ([`AuditEmitter::record_session_events`](crate::AuditEmitter::record_session_events)), which
//! only the Enterprise Edition has.
//!
//! An event says whose session it is, never anything secret: the device is in words OneUptime
//! spells out, and no token is ever in one.

use chrono::{DateTime, Utc};
use uuid::Uuid;

/// How a session that an emailed link signed in to says it signed in
/// (`UserSession.additionalInfo.signInMethod`, `SignInMethod.SignInLink`), for whoever writes it
/// and whoever reads it.
pub const SIGN_IN_LINK_METHOD: &str = "Sign-in link";

/// What happened to a session (`SessionEventAuditLogAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionAuditAction {
    /// A session started, by any way into OneUptime.
    SignIn,
    /// Its person signed out.
    SignOut,
    /// OneUptime ended it on time: an idle timeout, a session length, or 30 days without use.
    SessionTimeout,
    /// OneUptime ended it because something changed: the password, a blocked account, two-factor
    /// authentication required or reset.
    SessionRevoked,
}

impl SessionAuditAction {
    /// The action as an entry stores it (`AuditLogAction`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SignIn => "SignIn",
            Self::SignOut => "SignOut",
            Self::SessionTimeout => "SessionTimeout",
            Self::SessionRevoked => "SessionRevoked",
        }
    }
}

/// Whose session an event is about, which says where it is recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionOwner {
    /// A person's (`UserSession`): in every project they are a member of that records audit logs.
    User {
        /// Their account.
        user_id: Uuid,
    },
    /// A private status page's reader's (`StatusPagePrivateUserSession`): in the status page's
    /// project alone. A reader has no OneUptime account.
    StatusPageReader {
        /// The status page's project.
        project_id: Uuid,
        /// The status page.
        status_page_id: Uuid,
        /// The address they sign in with.
        email: Option<String>,
    },
}

/// One event of a session (`SessionAuditEvent`, `StatusPageSessionAuditEvent`): what is not
/// known is left out of its entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionAuditEvent {
    /// What happened.
    pub action: SessionAuditAction,
    /// The session: its sign-in and its end share it.
    pub session_id: Uuid,
    /// Whose it is.
    pub owner: SessionOwner,
    /// Why it ended, in OneUptime's words. Not on a sign-in.
    pub reason: Option<String>,
    /// How they signed in.
    pub sign_in_method: Option<String>,
    /// The single sign-on provider's name.
    pub sso_provider: Option<String>,
    /// The project whose own provider it is, for one of a project's: it is named in that
    /// project's audit log alone.
    pub sso_project_id: Option<Uuid>,
    /// The second factor they signed in with.
    pub second_factor: Option<String>,
    /// The device they signed in from: "Chrome 130 on macOS".
    pub device: Option<String>,
    /// The address of the request the event is about, or the last one the session was used from.
    pub ip_address: Option<String>,
    /// Where they signed in from, when the operator names the headers that say it.
    pub location: Option<String>,
    /// When they signed in. Not on a sign-in: the entry's own time says it.
    pub signed_in_at: Option<DateTime<Utc>>,
    /// When they last used it, as OneUptime knew.
    pub last_active_at: Option<DateTime<Utc>>,
    /// When it ran out, for a timeout.
    pub ended_at: Option<DateTime<Utc>>,
}

impl SessionAuditEvent {
    /// The event without what may not be known of it.
    pub fn new(action: SessionAuditAction, session_id: Uuid, owner: SessionOwner) -> Self {
        Self {
            action,
            session_id,
            owner,
            reason: None,
            sign_in_method: None,
            sso_provider: None,
            sso_project_id: None,
            second_factor: None,
            device: None,
            ip_address: None,
            location: None,
            signed_in_at: None,
            last_active_at: None,
            ended_at: None,
        }
    }
}

/// Why a sign-in to an existing account failed (`SignInFailureReason`, issue #6788).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignInFailureReason {
    /// The password was not the account's.
    WrongPassword,
    /// The authenticator app's code was wrong.
    WrongAuthenticatorCode,
    /// The backup code was wrong.
    WrongBackupCode,
    /// The security key was not accepted.
    SecurityKeyNotAccepted,
    /// The code was not checked: too many wrong ones came before it.
    TooManyWrongCodes,
    /// A master admin blocked the account.
    AccountBlocked,
    /// The account's address is not verified.
    EmailNotVerified,
    /// A password, while the server lets only single sign-on in.
    SingleSignOnRequired,
    /// A provider vouched for the person, and OneUptime refused the sign-in.
    SingleSignOnRefused,
}

impl SignInFailureReason {
    /// The reason as Node names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WrongPassword => "WrongPassword",
            Self::WrongAuthenticatorCode => "WrongAuthenticatorCode",
            Self::WrongBackupCode => "WrongBackupCode",
            Self::SecurityKeyNotAccepted => "SecurityKeyNotAccepted",
            Self::TooManyWrongCodes => "TooManyWrongCodes",
            Self::AccountBlocked => "AccountBlocked",
            Self::EmailNotVerified => "EmailNotVerified",
            Self::SingleSignOnRequired => "SingleSignOnRequired",
            Self::SingleSignOnRefused => "SingleSignOnRefused",
        }
    }

    /// What its entry says of it (`SIGN_IN_FAILURE_REASON_DESCRIPTIONS`).
    pub const fn description(self) -> &'static str {
        match self {
            Self::WrongPassword => "Wrong password",
            Self::WrongAuthenticatorCode => "Wrong authenticator code",
            Self::WrongBackupCode => "Wrong backup code",
            Self::SecurityKeyNotAccepted => "Security key not accepted",
            Self::TooManyWrongCodes => "Too many wrong codes",
            Self::AccountBlocked => "Account blocked by a server admin",
            Self::EmailNotVerified => "Email not verified",
            Self::SingleSignOnRequired => "Single sign-on required",
            Self::SingleSignOnRefused => "Single sign-on refused",
        }
    }
}

/// A failed attempt to sign in to an existing account (`SignInFailureAuditEvent`): never
/// anything the person typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInFailureAuditEvent {
    /// The account the attempt was made on.
    pub user_id: Uuid,
    /// The attempt: each project's entry about it is about the same attempt.
    pub attempt_id: Uuid,
    /// Why it failed.
    pub reason: SignInFailureReason,
    /// How it tried to sign in.
    pub sign_in_method: Option<String>,
    /// The single sign-on provider's name.
    pub sso_provider: Option<String>,
    /// The project whose own provider it is, for one of a project's: it is named in that
    /// project's audit log alone.
    pub sso_project_id: Option<Uuid>,
    /// The device it came from: "Chrome 130 on macOS".
    pub device: Option<String>,
    /// The address it came from.
    pub ip_address: Option<String>,
    /// Where it came from, when the operator names the headers that say it.
    pub location: Option<String>,
    /// How many attempts its entry stands for: it, and those counted since the account's last
    /// entry.
    pub failed_attempts: u64,
    /// When the first of them was made, when it stands for more than one.
    pub first_failed_at: Option<DateTime<Utc>>,
}

/// Why a person's session ended, read from the words it was revoked with
/// (`UserSession.revokedReason`): the action and the reason its entry says
/// (`SESSION_END_CAUSE_REVOKED_REASONS`, `SESSION_END_CAUSE_DESCRIPTIONS`,
/// `getSessionEndAuditLogAction`).
pub fn user_session_end(revoked_reason: Option<&str>) -> (SessionAuditAction, &'static str) {
    use SessionAuditAction::{SessionRevoked, SessionTimeout, SignOut};
    match revoked_reason.unwrap_or_default() {
        "User logout" => (SignOut, "Signed out"),
        "Idle timeout reached" => (SessionTimeout, "Idle timeout reached"),
        "Session length reached" => (SessionTimeout, "Session length reached"),
        "Refresh token expired" => (SessionTimeout, "Not used for 30 days"),
        "Password changed" => (SessionRevoked, "Password changed"),
        "Password reset" => (SessionRevoked, "Password reset"),
        "User blocked" => (SessionRevoked, "Account blocked by a server admin"),
        "Two factor auth required by admin" => (
            SessionRevoked,
            "Two-factor authentication required by a server admin",
        ),
        "Two factor auth reset by admin" => (
            SessionRevoked,
            "Two-factor authentication reset by a server admin",
        ),
        "Signed in without SSO" => (
            SessionRevoked,
            "Signed out by a server admin because single sign-on is required",
        ),
        "Sign-in settings cleared by admin" => (
            SessionRevoked,
            "Signed out by a server admin who cleared their sign-in settings",
        ),
        "Too many failed re-authentications" => (
            SessionRevoked,
            "Signed out after too many wrong attempts to confirm it was them",
        ),
        "Made a master admin" => (
            SessionRevoked,
            "Signed out when they were made a server admin",
        ),
        "Address proved" => (
            SessionRevoked,
            "Signed out when the owner of the email address first confirmed it",
        ),
        _ => (SessionRevoked, "Session ended"),
    }
}

/// Why a status page reader's session ended (`readStatusPageSessionEnd`).
pub fn status_page_session_end(revoked_reason: Option<&str>) -> (SessionAuditAction, &'static str) {
    use SessionAuditAction::{SessionRevoked, SessionTimeout, SignOut};
    match revoked_reason.unwrap_or_default() {
        "User logged out" => (SignOut, "Signed out"),
        "Refresh token expired" => (SessionTimeout, "Not used for 30 days"),
        "Password changed" => (SessionRevoked, "Password changed"),
        "Its sign-in is no longer accepted by the status page" => (
            SessionRevoked,
            "Sign-in no longer accepted by the status page",
        ),
        _ => (SessionRevoked, "Session ended"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_end_is_read_from_the_words_a_session_is_revoked_with() {
        use SessionAuditAction::{SessionRevoked, SessionTimeout, SignOut};
        for (reason, action, said) in [
            (Some("User logout"), SignOut, "Signed out"),
            (
                Some("Refresh token expired"),
                SessionTimeout,
                "Not used for 30 days",
            ),
            (Some("Password changed"), SessionRevoked, "Password changed"),
            (Some("Anything else"), SessionRevoked, "Session ended"),
            (None, SessionRevoked, "Session ended"),
        ] {
            assert_eq!(user_session_end(reason), (action, said), "{reason:?}");
        }
        assert_eq!(
            status_page_session_end(Some("User logged out")),
            (SignOut, "Signed out")
        );
        // A person's words are not a reader's.
        assert_eq!(
            status_page_session_end(Some("User logout")),
            (SessionRevoked, "Session ended")
        );
        assert_eq!(SignOut.as_str(), "SignOut");
        assert_eq!(SessionAuditAction::SignIn.as_str(), "SignIn");
        assert_eq!(
            SessionAuditAction::SessionTimeout.as_str(),
            "SessionTimeout"
        );
        assert_eq!(
            SessionAuditAction::SessionRevoked.as_str(),
            "SessionRevoked"
        );

        let sid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let ev = SessionAuditEvent::new(
            SessionAuditAction::SignIn,
            sid,
            SessionOwner::User { user_id: uid },
        );
        assert_eq!(ev.action, SessionAuditAction::SignIn);
        assert_eq!(ev.session_id, sid);
        assert_eq!(ev.owner, SessionOwner::User { user_id: uid });
        assert!(ev.reason.is_none());
        assert!(ev.sign_in_method.is_none());
        assert!(ev.ended_at.is_none());

        for (reason, expected_str, expected_desc) in [
            (
                SignInFailureReason::WrongPassword,
                "WrongPassword",
                "Wrong password",
            ),
            (
                SignInFailureReason::WrongAuthenticatorCode,
                "WrongAuthenticatorCode",
                "Wrong authenticator code",
            ),
            (
                SignInFailureReason::WrongBackupCode,
                "WrongBackupCode",
                "Wrong backup code",
            ),
            (
                SignInFailureReason::SecurityKeyNotAccepted,
                "SecurityKeyNotAccepted",
                "Security key not accepted",
            ),
            (
                SignInFailureReason::TooManyWrongCodes,
                "TooManyWrongCodes",
                "Too many wrong codes",
            ),
            (
                SignInFailureReason::AccountBlocked,
                "AccountBlocked",
                "Account blocked by a server admin",
            ),
            (
                SignInFailureReason::EmailNotVerified,
                "EmailNotVerified",
                "Email not verified",
            ),
            (
                SignInFailureReason::SingleSignOnRequired,
                "SingleSignOnRequired",
                "Single sign-on required",
            ),
            (
                SignInFailureReason::SingleSignOnRefused,
                "SingleSignOnRefused",
                "Single sign-on refused",
            ),
        ] {
            assert_eq!(reason.as_str(), expected_str);
            assert_eq!(reason.description(), expected_desc);
        }

        for (reason, action, desc) in [
            (
                Some("Idle timeout reached"),
                SessionTimeout,
                "Idle timeout reached",
            ),
            (
                Some("Session length reached"),
                SessionTimeout,
                "Session length reached",
            ),
            (Some("Password reset"), SessionRevoked, "Password reset"),
            (
                Some("User blocked"),
                SessionRevoked,
                "Account blocked by a server admin",
            ),
            (
                Some("Two factor auth required by admin"),
                SessionRevoked,
                "Two-factor authentication required by a server admin",
            ),
            (
                Some("Two factor auth reset by admin"),
                SessionRevoked,
                "Two-factor authentication reset by a server admin",
            ),
            (
                Some("Signed in without SSO"),
                SessionRevoked,
                "Signed out by a server admin because single sign-on is required",
            ),
            (
                Some("Sign-in settings cleared by admin"),
                SessionRevoked,
                "Signed out by a server admin who cleared their sign-in settings",
            ),
            (
                Some("Too many failed re-authentications"),
                SessionRevoked,
                "Signed out after too many wrong attempts to confirm it was them",
            ),
            (
                Some("Made a master admin"),
                SessionRevoked,
                "Signed out when they were made a server admin",
            ),
            (
                Some("Address proved"),
                SessionRevoked,
                "Signed out when the owner of the email address first confirmed it",
            ),
        ] {
            assert_eq!(user_session_end(reason), (action, desc), "{reason:?}");
        }

        for (reason, action, desc) in [
            (
                Some("Refresh token expired"),
                SessionTimeout,
                "Not used for 30 days",
            ),
            (Some("Password changed"), SessionRevoked, "Password changed"),
            (
                Some("Its sign-in is no longer accepted by the status page"),
                SessionRevoked,
                "Sign-in no longer accepted by the status page",
            ),
            (None, SessionRevoked, "Session ended"),
        ] {
            assert_eq!(
                status_page_session_end(reason),
                (action, desc),
                "{reason:?}"
            );
        }
    }
}
