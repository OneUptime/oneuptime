//! What to do about an answer of Google's that is no answer.

use crate::ConnectorError;

const NO_DELEGATION: &str = "In the Google Admin console, open Security > Access and data control > API controls > Manage domain-wide delegation and add the service account's client ID (client_id in the key) with the scope https://www.googleapis.com/auth/admin.reports.audit.readonly. Google can take a few minutes to apply it.";

/// Whether Google refused to let the account act as the administrator.
pub(super) fn lacks_delegation(error: &ConnectorError) -> bool {
    matches!(error.code(), Some("unauthorized_client" | "access_denied"))
}

/// What to do about the sign-in or the audit logs (`remediationFor`).
pub(super) fn remediation(error: &ConnectorError) -> &'static str {
    let said = error.message().to_lowercase();
    match (error.code().unwrap_or(""), error.status()) {
        _ if lacks_delegation(error) => NO_DELEGATION,
        ("invalid_grant", _) if said.contains("signature") => "Create a new key for the service account in the Google Cloud console (IAM & Admin > Service accounts > Keys) and paste it with Update credentials.",
        ("invalid_grant", _) => "Set Administrator email to a user of this Google Workspace who is an administrator with the Reports privilege, and check the server's clock: Google refuses an assertion signed more than a few minutes off.",
        ("accessNotConfigured" | "SERVICE_DISABLED", _) => "Turn on the Admin SDK API in the service account's Google Cloud project (APIs & Services > Library > Admin SDK API), wait a few minutes, and test again.",
        (_, Some(403)) => "The Administrator email must be an administrator with the Reports privilege - a super administrator has it. Assign it in the Google Admin console under Account > Admin roles, or choose another administrator.",
        (_, Some(401)) => "Google refused the access token. Test again; if it persists, create a new key for the service account and paste it with Update credentials.",
        (_, Some(429)) => "Google is limiting this project's Reports API requests. Wait a few minutes and test again; scheduled polls retry on their own.",
        (_, Some(500..)) => "Google failed on its side. Test again in a few minutes; if it persists, check the Google Workspace Status Dashboard.",
        (_, Some(400)) => "Google refused the request. Check that the service account key is for a project in good standing and that the Administrator email is a user of this Google Workspace.",
        _ => "OneUptime could not get an answer from Google. Check that the OneUptime API and worker processes can reach oauth2.googleapis.com and admin.googleapis.com.",
    }
}

/// What to do about Drive's log (`driveRemediation`).
pub(super) fn drive_remediation(error: &ConnectorError) -> &'static str {
    match error.status() {
        Some(400 | 403 | 404) => "Drive's audit log needs a Google Workspace edition that has it (Business Standard, Business Plus, Enterprise, Education and others), and an administrator with the Reports privilege. Turn the Drive activity option off if this Google Workspace has none.",
        _ => remediation(error),
    }
}
