//! What to do about an answer of Microsoft Graph's or the Management API's that is no answer, for
//! a connection's test and for the passes a read goes on without.

use super::client::{Cloud, GraphLog};
use super::passes::needs_premium;
use crate::ConnectorError;

fn host_of(address: &str) -> &str {
    address.trim_start_matches("https://")
}

/// What to do about `log` not being read (`graphRemediation`).
pub(super) fn graph_remediation(error: &ConnectorError, log: GraphLog, cloud: Cloud) -> String {
    let is_risk = log == GraphLog::RiskDetections;
    if needs_premium(error) {
        return if is_risk {
            "Identity Protection's risk detections need Microsoft Entra ID P1 or P2 (included in Microsoft 365 E3 and E5, and Business Premium); P2 gives every detection's details. They are imported from the first poll after the tenant has it."
        } else {
            "Sign-ins need Microsoft Entra ID P1 or P2 (included in Microsoft 365 E3 and E5, and Business Premium). They are imported from the first poll after the tenant has it."
        }
        .to_owned();
    }
    let is_beta = matches!(log, GraphLog::BackgroundSignIns | GraphLog::AppSignIns);
    match (error.status(), log) {
        (Some(403), GraphLog::RiskDetections) => "In the app registration, add the Microsoft Graph application permission IdentityRiskEvent.Read.All and select Grant admin consent. Identity Protection's risk detections also need Microsoft Entra ID P1 or P2. Consent takes a few minutes to apply.",
        (Some(403), GraphLog::DirectoryAudits) => "In the app registration, add the Microsoft Graph application permission AuditLog.Read.All and select Grant admin consent. Consent takes a few minutes to apply.",
        (Some(403), _) => "In the app registration, add the Microsoft Graph application permission AuditLog.Read.All and select Grant admin consent. If it is granted and sign-ins still answer 403, also grant Directory.Read.All: Microsoft documents that its sign-in list can ask for both. Consent takes a few minutes to apply.",
        (Some(400), _) if is_beta => "Microsoft Graph's beta sign-in list refused the request. Turn the Background and app sign-ins option off until it accepts it again; the connection's other records are still read.",
        (Some(401), _) => "Microsoft Graph refused the token. Check that the Cloud setting matches the tenant's cloud and that the app registration is enabled.",
        (Some(429), _) => "Microsoft Graph is throttling this app. Wait a few minutes and test again; scheduled polls retry on their own.",
        (Some(500..), _) => "Microsoft Graph failed on its side. Test again in a few minutes; if it persists, check the Microsoft 365 service health page.",
        _ => {
            return format!(
                "OneUptime could not get an answer from Microsoft Graph. Check that the OneUptime API and worker processes can reach {}.",
                host_of(cloud.graph)
            )
        }
    }
    .to_owned()
}

/// What to do about the Microsoft 365 audit log not being read; about a content type that could
/// not be subscribed to when there is no `error` (`microsoft365Remediation`).
pub(super) fn microsoft_365_remediation(error: Option<&ConnectorError>, cloud: Cloud) -> String {
    let code = error.and_then(ConnectorError::code).unwrap_or("");
    let status = error.and_then(ConnectorError::status).unwrap_or(0);
    let knows_no_tenant = matches!(code, "AF20010" | "AF20011" | "AF20012" | "AF20013");
    if knows_no_tenant {
        "The Office 365 Management API does not know this tenant by the Directory (tenant) ID given. Copy the tenant's GUID from the Overview page in the Microsoft Entra admin center.".to_owned()
    } else if matches!(status, 401 | 403) || code == "AF10001" {
        "In the app registration, add the Office 365 Management APIs application permission ActivityFeed.Read (API permissions > Add a permission > Office 365 Management APIs) and select Grant admin consent.".to_owned()
    } else if status == 429 || code == "AF429" {
        "The Office 365 Management API is throttling this app. Polls read the window again on their own.".to_owned()
    } else if status >= 500 {
        "The Office 365 Management API failed on its side. Polls read the window again on their own; if it persists, check the Microsoft 365 service health page.".to_owned()
    } else {
        format!(
            "Check that auditing is on for the tenant (Microsoft Purview portal > Audit: Start recording user and admin activity), that no administrator turned off this app's subscription, that the Cloud setting is the tenant's Microsoft 365 plan, and that the OneUptime worker processes can reach {}.",
            host_of(cloud.manage)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::microsoft_entra_id::client::CLOUDS;

    #[test]
    fn entra_and_m365_remediations_cover_every_status_and_code_branch() {
        let cloud = CLOUDS[0];
        let premium =
            ConnectorError::new("b2c").with_code("Authentication_RequestFromUnsupportedUserRole");
        let _ = graph_remediation(&premium, GraphLog::RiskDetections, cloud);
        let _ = graph_remediation(&premium, GraphLog::SignIns, cloud);

        assert!(graph_remediation(
            &ConnectorError::new("denied").with_status(403),
            GraphLog::RiskDetections,
            cloud
        )
        .contains("IdentityRiskEvent.Read.All"));
        assert!(graph_remediation(
            &ConnectorError::new("denied").with_status(403),
            GraphLog::DirectoryAudits,
            cloud
        )
        .contains("AuditLog.Read.All"));
        assert!(graph_remediation(
            &ConnectorError::new("denied").with_status(403),
            GraphLog::SignIns,
            cloud
        )
        .contains("Directory.Read.All"));
        assert!(graph_remediation(
            &ConnectorError::new("bad").with_status(400),
            GraphLog::BackgroundSignIns,
            cloud
        )
        .contains("beta sign-in"));
        assert!(graph_remediation(
            &ConnectorError::new("unauth").with_status(401),
            GraphLog::SignIns,
            cloud
        )
        .contains("refused the token"));
        assert!(graph_remediation(
            &ConnectorError::new("slow").with_status(429),
            GraphLog::SignIns,
            cloud
        )
        .contains("throttling"));
        assert!(graph_remediation(
            &ConnectorError::new("oops").with_status(503),
            GraphLog::SignIns,
            cloud
        )
        .contains("failed on its side"));
        assert!(
            graph_remediation(&ConnectorError::new("net"), GraphLog::SignIns, cloud)
                .contains("graph.microsoft.com")
        );

        assert!(microsoft_365_remediation(
            Some(&ConnectorError::new("unknown").with_code("AF20010")),
            cloud
        )
        .contains("does not know this tenant"));
        assert!(microsoft_365_remediation(
            Some(&ConnectorError::new("denied").with_status(403)),
            cloud
        )
        .contains("ActivityFeed.Read"));
        assert!(microsoft_365_remediation(
            Some(&ConnectorError::new("slow").with_code("AF429")),
            cloud
        )
        .contains("throttling"));
        assert!(microsoft_365_remediation(
            Some(&ConnectorError::new("err").with_status(502)),
            cloud
        )
        .contains("failed on its side"));
        assert!(microsoft_365_remediation(None, cloud).contains("manage.office.com"));
    }
}
