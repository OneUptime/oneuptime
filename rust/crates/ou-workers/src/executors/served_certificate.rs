//! `InstanceHealth:EvaluateServedCertificate` (#14399, Node's
//! `App/FeatureSet/Workers/Jobs/InstanceHealth/{EvaluateServedCertificate,ServedCertificateNotification}.ts`):
//! telling the master admins when browsers refuse this server's certificate
//! (#12970).
//!
//! Every fifteen minutes, when HTTP_PROTOCOL=https: the certificate people
//! get at https://HOST, read from the server itself
//! (`ou_admin::tls_certificates::check_served_certificate`, kept ten
//! minutes, shared with OneUptime Health), and one email to every master
//! admin when browsers refuse it or it expires within two weeks - whoever
//! ends TLS: OneUptime's ingress, the operator's proxy, a load balancer or
//! cert-manager - under the instance-health lease, so two replicas never
//! tell twice. Nothing more while it stays so; a `Resolved` entry once it is
//! fine. A check that could not open HOST (hairpin NAT, split DNS) holds
//! where it is: nothing is known, so nothing is said. Nor is the ingress's
//! temporary certificate while OneUptime is still ordering HOST's first
//! one: only once an order has failed, or when nothing orders one
//! (PROVISION_SSL off). Nothing over plain HTTP, and nothing is asked of
//! any server but HOST.

use chrono::{DateTime, Utc};
use ou_admin::health_catalogue::format_time;
use ou_admin::tls_certificates::{
    check_served_certificate, iso_time, read_certificate_order_failure, ServedCertificateFact,
    ServedCertificateState, TlsCertificateSettings,
};
use serde_json::{json, Map, Value};

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::health_record::run_with_instance_health_lease;
use crate::executors::instance_capacity::read_latest_health_log;
use crate::executors::instance_health_notification::{
    evaluate_instance_health_notification, InstanceHealthCheckResult, InstanceHealthNotification,
    NotificationOutcome,
};
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::ChannelDispatcher;

/// The job (`SERVED_CERTIFICATE_JOB_NAME`).
pub const SERVED_CERTIFICATE_JOB_NAME: &str = "InstanceHealth:EvaluateServedCertificate";
/// Its instance-health lease (`LEASE_KEY`).
pub const SERVED_CERTIFICATE_LEASE: &str = "oneuptime:instance-health:served-certificate";
/// Its stream (`InstanceHealthLogEventType.ServedCertificateNotification`).
pub const SERVED_CERTIFICATE_EVENT_TYPE: &str = "ServedCertificateNotification";
/// Its email (`EmailTemplateType.ServedCertificateWarning`).
pub const SERVED_CERTIFICATE_TEMPLATE: &str = "ServedCertificateWarning.hbs";
/// Where the email's button opens: OneUptime Health (`SERVED_CERTIFICATE_HEALTH_ROUTE`).
pub const SERVED_CERTIFICATE_HEALTH_ROUTE: &str = "/health";
/// The button (`SERVED_CERTIFICATE_HEALTH_PAGE_BUTTON_TEXT`).
pub const SERVED_CERTIFICATE_HEALTH_PAGE_BUTTON_TEXT: &str = "View OneUptime Health";

/// The renewal of your own certificate for HOST (`OWN_CERTIFICATE_RENEWAL`).
const OWN_CERTIFICATE_RENEWAL: &str = "Put the renewed certificate and its key in the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name (Docker Compose), or in the Secret ssl.certificate.existingSecret names (Kubernetes): the ingress serves them within a minute or two, with no restart.";

/// What people get, as the email says it (`WHAT_IT_IS`).
fn what_it_is(state: ServedCertificateState) -> &'static str {
    match state {
        ServedCertificateState::Placeholder => {
            "a temporary certificate: Let's Encrypt has not issued one yet"
        }
        ServedCertificateState::Untrusted => "a certificate browsers do not trust",
        ServedCertificateState::WrongName => "a certificate for another name",
        ServedCertificateState::Expired => "a certificate that has expired",
        ServedCertificateState::ExpiringSoon => "a certificate that expires within two weeks",
        ServedCertificateState::Ok => "a valid certificate",
        ServedCertificateState::Unreachable => "nothing OneUptime could read",
    }
}

/// What to do about it, as the email says it (`WHAT_TO_DO`).
fn what_to_do(state: ServedCertificateState) -> &'static str {
    match state {
        ServedCertificateState::Placeholder => "OneUptime Health gives the reason Let's Encrypt's last order failed and what to do about it; the CoreSSL lines in the app logs say it too.",
        ServedCertificateState::Untrusted => "Serve a certificate from an authority browsers trust, with its whole chain, where TLS ends: OneUptime's ingress, your proxy, load balancer or cert-manager.",
        ServedCertificateState::WrongName => "Serve a certificate whose names include this address where TLS ends: OneUptime's ingress, your proxy, load balancer or cert-manager.",
        ServedCertificateState::Expired | ServedCertificateState::ExpiringSoon => "Renew it where it is issued: OneUptime renews its own (PROVISION_SSL=true) and the CoreSSL lines in the app logs say why it did not; your proxy, load balancer or cert-manager renews theirs.",
        ServedCertificateState::Ok | ServedCertificateState::Unreachable => "",
    }
}

/// The same, when the ingress serves your own certificate for HOST
/// (`OWN_CERTIFICATE_WHAT_IT_IS`): its temporary one means yours cannot be
/// served.
fn own_what_it_is(state: ServedCertificateState) -> Option<&'static str> {
    (state == ServedCertificateState::Placeholder)
        .then_some("a temporary certificate: the ingress cannot serve your own certificate")
}

/// (`OWN_CERTIFICATE_WHAT_TO_DO`): a renewed one goes where its files or
/// Secret are.
fn own_what_to_do(state: ServedCertificateState) -> Option<&'static str> {
    match state {
        ServedCertificateState::Placeholder => Some("The ingress's log says why, as npm run doctor (Docker Compose) and diagnose.sh (Kubernetes) do: a key that is not the certificate's, a certificate that does not cover HOST or has expired, or a file it cannot read."),
        ServedCertificateState::Untrusted => Some("Put your certificate, followed by its whole chain, in the file SSL_CERTIFICATE_FILE names (Docker Compose) or the Secret ssl.certificate.existingSecret names (Kubernetes). If your own certificate authority issued it, have OneUptime trust that authority too: TRUSTED_CA_CERTIFICATES_FILE, or ssl.trustedCaBundle."),
        ServedCertificateState::Expired | ServedCertificateState::ExpiringSoon => {
            Some(OWN_CERTIFICATE_RENEWAL)
        }
        _ => None,
    }
}

/// What the state machine is handed for what was read
/// (`toServedCertificateCheckResult`): breaching, clear, or `None` when
/// nothing can be said now - not read, could not be opened, or HOST's first
/// certificate is still being ordered (`is_provisioning_ssl` and no
/// `host_order_error`, why HOST's last order failed).
pub fn to_served_certificate_check_result(
    fact: Option<&ServedCertificateFact>,
    is_provisioning_ssl: bool,
    host_order_error: Option<&str>,
) -> Option<InstanceHealthCheckResult> {
    let fact = fact.filter(|fact| fact.state != ServedCertificateState::Unreachable)?;
    let host_order_error = host_order_error.filter(|error| !error.is_empty());
    if fact.state == ServedCertificateState::Placeholder
        && is_provisioning_ssl
        && host_order_error.is_none()
    {
        return None;
    }
    let url = format!("https://{}", fact.address);
    let own = |words: Option<&'static str>| words.filter(|_| fact.is_own());
    let what_it_is = own(own_what_it_is(fact.state)).unwrap_or_else(|| what_it_is(fact.state));
    let what_to_do = own(own_what_to_do(fact.state)).unwrap_or_else(|| what_to_do(fact.state));
    let detail = |title: &str, text: String| (title.to_string(), text);
    let mut details = vec![
        detail("Address: ", url.clone()),
        detail("Served: ", what_it_is.to_string()),
    ];
    let issuer = fact.issuer.clone().filter(|issuer| !issuer.is_empty());
    if let Some(issuer) = &issuer {
        details.push(detail("Issued by: ", issuer.clone()));
    }
    if let Some(expires_at) = fact.expires_at {
        details.push(detail("Expires: ", format_time(expires_at)));
    }
    if let Some(reason) = fact.reason.clone().filter(|reason| !reason.is_empty()) {
        details.push(detail("Browsers' reason: ", reason));
    }
    if let Some(error) =
        host_order_error.filter(|_| fact.state == ServedCertificateState::Placeholder)
    {
        details.push(detail("Last order: ", error.to_string()));
    }
    let mut metadata = Map::new();
    metadata.insert("state".to_string(), json!(fact.state.as_str()));
    metadata.insert("address".to_string(), json!(fact.address));
    if let Some(issuer) = issuer {
        metadata.insert("issuer".to_string(), json!(issuer));
    }
    if let Some(expires_at) = fact.expires_at {
        metadata.insert("expiresAt".to_string(), json!(iso_time(expires_at)));
    }
    let is_expiring = fact.state == ServedCertificateState::ExpiringSoon;
    Some(InstanceHealthCheckResult {
        is_breaching: fact.state != ServedCertificateState::Ok,
        is_critical: !is_expiring,
        subject: format!("People who open {url} get {what_it_is}"),
        badge_text: if is_expiring {
            "Certificate expiring"
        } else {
            "Certificate refused"
        }
        .to_string(),
        details,
        remediation: what_to_do.to_string(),
        breach_message: format!(
            "The certificate people get at {url} needs attention: {what_it_is}."
        ),
        resolved_message: format!("The certificate people get at {url} is valid again."),
        observed_percent: None,
        threshold_percent: None,
        metadata: Value::Object(metadata),
    })
}

/// One run, under the lease (`evaluateServedCertificate`): what HOST serves,
/// why HOST's last order failed while OneUptime orders its certificate, and
/// the stream moved by them.
pub async fn evaluate_served_certificate_now(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Result<NotificationOutcome, HandlerError> {
    let settings = TlsCertificateSettings::from_env(&deps.env);
    let fact = check_served_certificate(&settings, now, false).await;
    // Why HOST's last order failed, for the ingress's temporary certificate.
    let host_order_error = if settings.is_provisioning_ssl {
        read_certificate_order_failure(deps.cache.as_ref(), &settings.host_domain())
            .await
            .map(|failure| failure.error)
    } else {
        None
    };
    let latest = read_latest_health_log(&deps.pool, SERVED_CERTIFICATE_EVENT_TYPE)
        .await
        .map_err(failed)?;
    let notification = InstanceHealthNotification {
        event_type: SERVED_CERTIFICATE_EVENT_TYPE,
        template: SERVED_CERTIFICATE_TEMPLATE,
        health_route: SERVED_CERTIFICATE_HEALTH_ROUTE,
        health_page_button_text: SERVED_CERTIFICATE_HEALTH_PAGE_BUTTON_TEXT,
        // Over plain HTTP there is no certificate to tell of.
        is_enabled: fact.is_some(),
        check: to_served_certificate_check_result(
            fact.as_ref(),
            settings.is_provisioning_ssl,
            host_order_error.as_deref(),
        ),
    };
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    evaluate_instance_health_notification(deps, &dispatcher, &notification, latest.as_ref(), now)
        .await
        .map_err(failed)
}

/// `InstanceHealth:EvaluateServedCertificate`: [`evaluate_served_certificate_now`]
/// under the instance-health lease. 1 when it ran here, 0 when another
/// replica held the lease (that one does the work) or the run's time was up.
pub async fn evaluate_served_certificate(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let outcome = run_with_instance_health_lease(deps, SERVED_CERTIFICATE_LEASE, || {
        evaluate_served_certificate_now(deps, Utc::now())
    })
    .await
    // The run fails, so its failure is counted and shown (#12930).
    .inspect_err(|err| tracing::error!("{SERVED_CERTIFICATE_JOB_NAME}: {err}"))?;
    Ok(u64::from(outcome.is_some()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    const HOST: &str = "oneuptime.example.com";

    fn served(state: ServedCertificateState) -> ServedCertificateFact {
        ServedCertificateFact {
            state,
            address: HOST.to_string(),
            issuer: Some("Acme CA".to_string()),
            expires_at: Utc.with_ymd_and_hms(2026, 12, 14, 10, 0, 0).single(),
            days_until_expiry: Some(10),
            reason: None,
            checked_at: Utc::now(),
            is_own_certificate: None,
        }
    }

    fn result(
        fact: &ServedCertificateFact,
        is_provisioning_ssl: bool,
        host_order_error: Option<&str>,
    ) -> Result<InstanceHealthCheckResult, String> {
        to_served_certificate_check_result(Some(fact), is_provisioning_ssl, host_order_error)
            .ok_or_else(|| format!("{:?} says something", fact.state))
    }

    fn details(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter()
            .map(|(title, text)| ((*title).to_string(), (*text).to_string()))
            .collect()
    }

    #[test]
    fn a_certificate_at_the_operators_proxy_expiring_in_ten_days_names_its_issuer_and_date(
    ) -> Result<(), String> {
        let check = result(&served(ServedCertificateState::ExpiringSoon), false, None)?;
        assert!(check.is_breaching);
        assert!(!check.is_critical);
        assert_eq!(
            check.subject,
            "People who open https://oneuptime.example.com get a certificate that expires within two weeks"
        );
        assert_eq!(check.badge_text, "Certificate expiring");
        assert_eq!(
            check.details,
            details(&[
                ("Address: ", "https://oneuptime.example.com"),
                ("Served: ", "a certificate that expires within two weeks"),
                ("Issued by: ", "Acme CA"),
                ("Expires: ", "2026-12-14 10:00 UTC"),
            ])
        );
        assert!(check.remediation.contains("Renew it where it is issued"));
        assert!(check.remediation.contains("load balancer or cert-manager"));
        assert_eq!(
            check.metadata,
            json!({
                "state": "expiring-soon",
                "address": HOST,
                "issuer": "Acme CA",
                "expiresAt": "2026-12-14T10:00:00.000Z",
            })
        );
        assert_eq!(
            check.breach_message,
            "The certificate people get at https://oneuptime.example.com needs attention: a certificate that expires within two weeks."
        );
        assert_eq!(
            check.resolved_message,
            "The certificate people get at https://oneuptime.example.com is valid again."
        );
        Ok(())
    }

    #[test]
    fn hosts_failed_first_order_is_told_with_lets_encrypts_reason() -> Result<(), String> {
        let reason = "Let's Encrypt refused the order: CAA record for oneuptime.example.com prevents issuance.";
        let placeholder = ServedCertificateFact {
            issuer: Some("OneUptime".to_string()),
            ..served(ServedCertificateState::Placeholder)
        };
        let check = result(&placeholder, true, Some(reason))?;
        assert!(check.is_breaching && check.is_critical);
        assert_eq!(check.badge_text, "Certificate refused");
        assert_eq!(
            check.subject,
            "People who open https://oneuptime.example.com get a temporary certificate: Let's Encrypt has not issued one yet"
        );
        assert!(check
            .details
            .contains(&("Last order: ".to_string(), reason.to_string())));
        // While the first order is still on its way, nothing is said yet;
        // where nothing orders one, the temporary certificate is told at once.
        assert_eq!(
            to_served_certificate_check_result(Some(&placeholder), true, None),
            None
        );
        assert_eq!(
            to_served_certificate_check_result(Some(&placeholder), true, Some("")),
            None
        );
        // The job reads no order of HOST's while nothing orders one.
        let unordered = result(&placeholder, false, None)?;
        assert!(unordered.is_breaching && unordered.is_critical);
        assert!(!unordered
            .details
            .iter()
            .any(|(title, _)| title == "Last order: "));
        Ok(())
    }

    #[test]
    fn a_refused_certificate_is_critical() -> Result<(), String> {
        for (state, words) in [
            (
                ServedCertificateState::Untrusted,
                "a certificate browsers do not trust",
            ),
            (
                ServedCertificateState::WrongName,
                "a certificate for another name",
            ),
            (
                ServedCertificateState::Expired,
                "a certificate that has expired",
            ),
        ] {
            let check = result(&served(state), false, None)?;
            assert!(check.is_breaching && check.is_critical, "{state:?}");
            assert!(check.subject.contains(words), "{}", check.subject);
        }
        let untrusted = ServedCertificateFact {
            reason: Some("DEPTH_ZERO_SELF_SIGNED_CERT".to_string()),
            ..served(ServedCertificateState::Untrusted)
        };
        assert!(result(&untrusted, false, None)?.details.contains(&(
            "Browsers' reason: ".to_string(),
            "DEPTH_ZERO_SELF_SIGNED_CERT".to_string()
        )));
        Ok(())
    }

    #[test]
    fn nothing_is_said_of_what_could_not_be_read_and_a_valid_one_clears() -> Result<(), String> {
        let unreachable = ServedCertificateFact {
            reason: Some("ETIMEDOUT".to_string()),
            ..served(ServedCertificateState::Unreachable)
        };
        assert_eq!(
            to_served_certificate_check_result(Some(&unreachable), false, None),
            None
        );
        assert_eq!(to_served_certificate_check_result(None, false, None), None);
        let valid = result(&served(ServedCertificateState::Ok), false, None)?;
        assert!(!valid.is_breaching);
        Ok(())
    }

    #[test]
    fn your_own_certificate_is_told_where_its_files_are() -> Result<(), String> {
        let own = |state| ServedCertificateFact {
            is_own_certificate: Some(true),
            ..served(state)
        };
        let placeholder = result(&own(ServedCertificateState::Placeholder), false, None)?;
        assert!(placeholder.is_critical);
        assert_eq!(
            placeholder.subject,
            "People who open https://oneuptime.example.com get a temporary certificate: the ingress cannot serve your own certificate"
        );
        assert!(placeholder
            .remediation
            .contains("The ingress's log says why"));
        let expiring = result(&own(ServedCertificateState::ExpiringSoon), false, None)?;
        assert_eq!(
            expiring.subject,
            "People who open https://oneuptime.example.com get a certificate that expires within two weeks"
        );
        assert_eq!(expiring.remediation, OWN_CERTIFICATE_RENEWAL);
        let untrusted = result(&own(ServedCertificateState::Untrusted), false, None)?;
        assert!(untrusted
            .remediation
            .contains("TRUSTED_CA_CERTIFICATES_FILE"));
        // A name the ingress serves for another is not yours to renew.
        let wrong = result(&own(ServedCertificateState::WrongName), false, None)?;
        assert_eq!(
            wrong.remediation,
            what_to_do(ServedCertificateState::WrongName)
        );
        Ok(())
    }
}
