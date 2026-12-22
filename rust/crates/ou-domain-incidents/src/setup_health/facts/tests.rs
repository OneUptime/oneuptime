use super::*;
use serde_json::json;

#[test]
fn a_host_monitor_watches_each_of_its_steps_hosts() {
    let steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [
                {"_type": "MonitorStep", "value": {"hostMonitor": {"hostIdentifier": "web-1", "resourceId": " a "}}},
                {"_type": "MonitorStep", "value": {"hostMonitor": "not an object"}},
                {"_type": "MonitorStep", "value": {"dockerMonitor": {"hostIdentifier": "x"}}}
            ]
        }
    });
    assert_eq!(
        monitor_watches(Some("Host"), Some(&steps)),
        vec![MonitorWatch {
            kind: RecordKind::Host,
            resource_id: "a".to_string(),
            identifier: "web-1".to_string(),
        }]
    );
    assert!(monitor_watches(Some("Website"), Some(&steps)).is_empty());
}

#[test]
fn a_twilio_config_fails_for_what_it_is_used_for() {
    assert_eq!(
        twilio_failing(&["account"], Some("SMS only")),
        Some(TwilioFailing::Sms)
    );
    assert_eq!(
        twilio_failing(&["account"], Some("Calls only")),
        Some(TwilioFailing::Calls)
    );
    assert_eq!(
        twilio_failing(&["account"], None),
        Some(TwilioFailing::SmsAndCalls)
    );
    assert_eq!(
        twilio_failing(&["sms", "call"], None),
        Some(TwilioFailing::SmsAndCalls)
    );
    assert_eq!(twilio_failing(&["sms"], None), Some(TwilioFailing::Sms));
    assert_eq!(twilio_failing(&["call"], None), Some(TwilioFailing::Calls));
    assert_eq!(twilio_failing(&[], None), None);
}

#[test]
fn a_senders_status_takes_its_earliest_failure_and_its_newest_words() {
    let health = json!({
        "sms": {"failingSince": "2026-12-01T00:00:00.000Z", "lastFailedAt": "2026-12-03T00:00:00.000Z", "lastFailure": " old ", "errorCode": 21211},
        "call": {"failingSince": "2026-12-02T00:00:00.000Z", "lastFailedAt": "2026-12-04T00:00:00.000Z", "lastFailure": "new", "errorCode": "  "},
        "account": {"lastSucceededAt": "2026-11-01T00:00:00.000Z"}
    });
    let status = sender_status(Some(&health), &["account", "sms", "call"]);
    assert_eq!(
        status
            .failing_since
            .map(super::super::model::iso)
            .as_deref(),
        Some("2026-12-01T00:00:00.000Z")
    );
    assert_eq!(status.last_failure.as_deref(), Some("new"));
    assert_eq!(status.error_code, None);
    assert_eq!(status.failing_parts, vec!["sms", "call"]);
}

#[test]
fn a_notice_is_read_only_when_whole() {
    let notice = json!({
        "state": "renewal-failing",
        "reason": "The CA refused.",
        "stopsWorkingAt": "2026-12-20T00:00:00Z",
        "foundAt": "2026-12-10T00:00:00Z"
    });
    assert_eq!(
        certificate_notice(Some(&notice)),
        Some(DomainCertificateNoticeFact {
            reason: CertificateEndingReason::RenewalFailing,
            why: "The CA refused.".to_string(),
            stops_working_at: "2026-12-20T00:00:00.000Z".to_string(),
        })
    );
    let mut no_found_at = notice.clone();
    if let Some(object) = no_found_at.as_object_mut() {
        object.remove("foundAt");
    }
    assert_eq!(certificate_notice(Some(&no_found_at)), None);
    let uploaded = json!({"state": "uploaded-expires-soon", "reason": "", "stopsWorkingAt": "2026-12-20T00:00:00Z", "foundAt": "2026-12-10T00:00:00Z"});
    assert_eq!(certificate_notice(Some(&uploaded)), None);
}

#[test]
fn hidden_products_are_those_a_member_chose_to_hide() {
    let chosen = json!({"hidden": ["dashboards", "nonsense"], "chosenBy": "member"});
    assert!(is_hidden(Some(&chosen), ProductKey::Dashboards));
    assert!(!is_hidden(Some(&chosen), ProductKey::Forms));
    let goals = json!({"hidden": ["dashboards"], "chosenBy": "goals"});
    assert!(!is_hidden(Some(&goals), ProductKey::Dashboards));
    assert!(!is_hidden(None, ProductKey::Dashboards));
}

#[test]
fn the_email_fingerprint_is_nodes_hmac_of_the_saved_settings() {
    let mut columns: HashMap<&'static str, Option<String>> = HashMap::new();
    columns.insert("emailServerType", Some("Sendgrid".to_string()));
    columns.insert("sendgridApiKey", Some("key".to_string()));
    columns.insert("sendgridFromEmail", Some("a@b.c".to_string()));
    // The message Node signs: each part as its length, a colon and itself.
    let message = "26:server-sending-settings:v15:email8:Sendgrid3:key5:a@b.c0:";
    let mut mac = Hmac::<Sha256>::new_from_slice(b"secret").ok();
    if let Some(mac) = mac.as_mut() {
        mac.update(message.as_bytes());
    }
    let expected: Option<String> = mac.map(|mac| hex::encode(mac.finalize().into_bytes()));
    assert_eq!(email_settings_fingerprint(&columns, "secret"), expected);
}

#[test]
fn the_email_settings_in_use_are_the_variables_once_they_are_set() {
    let saved: HashMap<&'static str, Option<String>> = HashMap::from([
        ("emailServerType", Some("Sendgrid".to_string())),
        ("sendgridApiKey", Some("key".to_string())),
        ("sendgridFromEmail", Some("a@b.c".to_string())),
    ]);
    let unset = ServerEmailEnvironmentReading::default();
    assert_eq!(
        current_email_fingerprint(Some(&saved), &unset, "secret"),
        email_settings_fingerprint(&saved, "secret")
    );
    // No row is one that holds nothing: Custom SMTP, with the choices the senders take.
    assert_eq!(
        current_email_fingerprint(None, &unset, "secret"),
        email_settings_fingerprint(&HashMap::new(), "secret")
    );
    assert_eq!(
        describe_email_settings(Some(&HashMap::new())),
        [
            "email",
            "Custom SMTP",
            "SMTP",
            "",
            "",
            "false",
            "Username and Password",
            "",
            "",
            "Client Credentials",
            "",
            "",
            "",
            "",
            "",
            ""
        ]
    );

    let smtp = read_email_environment(&EnvSource::from_pairs([
        ("GLOBAL_EMAIL_SERVER_TYPE", "custom-smtp"),
        ("GLOBAL_EMAIL_FROM_EMAIL", " Alerts@Example.com "),
        ("GLOBAL_EMAIL_FROM_NAME", "Alerts"),
        ("GLOBAL_EMAIL_SMTP_HOST", "smtp.example.com"),
        ("GLOBAL_EMAIL_SMTP_PORT", "587"),
        ("GLOBAL_EMAIL_SMTP_REQUIRE_TLS", "TRUE"),
        ("GLOBAL_EMAIL_SMTP_USERNAME", "mailer"),
        ("GLOBAL_EMAIL_SMTP_PASSWORD", "pa ss"),
        ("GLOBAL_EMAIL_SENDGRID_API_KEY", "ignored"),
    ]));
    assert!(smtp.is_usable(), "{:?}", smtp.problems);
    let described =
        describe_email_settings(smtp.settings.as_ref().map(environment_columns).as_ref());
    assert_eq!(
        described,
        [
            "email",
            "Custom SMTP",
            "SMTP",
            "smtp.example.com",
            "587",
            "true",
            "Username and Password",
            "mailer",
            "pa ss",
            "Client Credentials",
            "",
            "",
            "",
            "",
            "alerts@example.com",
            "Alerts"
        ]
    );
    assert_eq!(
        current_email_fingerprint(Some(&saved), &smtp, "secret"),
        settings_fingerprint(&described, "secret")
    );

    // Variables with something wrong send nothing, whatever is saved.
    let broken = read_email_environment(&EnvSource::from_pairs([(
        "GLOBAL_EMAIL_SERVER_TYPE",
        "resend",
    )]));
    assert!(broken.is_set && !broken.is_usable());
    let nothing = settings_fingerprint(
        &["email".to_string(), "sends-nothing".to_string()],
        "secret",
    );
    assert_eq!(
        current_email_fingerprint(Some(&saved), &broken, "secret"),
        nothing
    );
    let unknown_type = read_email_environment(&EnvSource::from_pairs([(
        "GLOBAL_EMAIL_SERVER_TYPE",
        "carrier-pigeon",
    )]));
    assert_eq!(
        current_email_fingerprint(Some(&saved), &unknown_type, "secret"),
        nothing
    );
}

#[test]
fn javascript_slices_count_utf16_units() {
    assert_eq!(js_slice("abc", 2), "ab");
    assert_eq!(js_slice("a😀b", 2), "a");
    assert_eq!(js_slice("a😀b", 3), "a😀");
}
