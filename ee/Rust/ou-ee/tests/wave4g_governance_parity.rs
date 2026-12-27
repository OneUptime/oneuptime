//! Wave 4G parity & 100%-coverage tests for `#14482`:
//! - Full 14-rule Team Compliance evaluator & PostgreSQL loader (`team_compliance.rs`)
//! - White-Label branding partial updates, `websiteUrl`, Node wire responses (`help_and_support.rs`, `pg_governance.rs`)
//! - Help & Support single-item merge, validation, `HelpAndSupportAnswerJSON`, and `HELP_AND_SUPPORT_*` seeding

#[path = "support/identity.rs"]
mod identity;

use aws_lc_rs::signature::KeyPair as _;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt as _;
use identity::{tenant, Identities};
use ou_config::EnvSource;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::testing::fresh_pool;
use ou_ee::governance::{BrandingSettings, SniffedImageKind};
use ou_ee::help_and_support::{
    apply_help_item_change, apply_white_label_update, build_help_and_support_answer,
    image_extension, read_help_and_support_seed, read_help_and_support_settings,
    read_help_item_change, read_seeded_items, to_help_and_support_json,
    to_seeded_help_and_support_json, to_white_label_settings_response, validate_help_email,
    validate_help_link, validate_invite_message, validate_product_name, validate_website_url,
    BrandingImageKind, HelpChoice, HelpItem, HELP_AND_SUPPORT_LINKS_ITEMS, HELP_ITEMS,
};
use ou_ee::license::{
    compute_ed25519_jwk_thumbprint, issue_license_token, InMemoryLicenseInputsLoader,
    LicenseInputs, LicenseProvider, LicenseTokenClaims, TrustedLicenseKeyRing,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER,
};
use ou_ee::pg_governance::{
    build_pg_help_and_support_router, build_pg_team_compliance_router, build_pg_white_label_router,
    PgGovernanceApiState, PgGovernanceStore,
};
use ou_ee::team_compliance::{
    evaluate_team_compliance, normalize_channels, rule_definition, ComplianceChannel,
    ComplianceMemberInput, ComplianceRuleInput, CustomChannelAvailability, MethodRecord,
    NotificationRuleInput, ProjectChannelSwitches, TeamComplianceInput, TeamComplianceSeverityJson,
    ALL_CHANNELS,
};
use ou_security::ClusterKeyAuthorization;
use ou_testkit::CapturedLog;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PNG_1X1_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn make_license_provider(white_label: bool) -> Result<Arc<LicenseProvider>, String> {
    let rng = aws_lc_rs::rand::SystemRandom::new();
    let pkcs8 = aws_lc_rs::signature::Ed25519KeyPair::generate_pkcs8(&rng)
        .map_err(|e| format!("pkcs8: {e}"))?;
    let kp = aws_lc_rs::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
        .map_err(|e| format!("kp: {e}"))?;
    let raw_pub: [u8; 32] = kp
        .public_key()
        .as_ref()
        .try_into()
        .map_err(|_| "pub len".to_string())?;
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(&raw_pub);
    let pem = format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        BASE64_STD.encode(&spki)
    );
    let kid = compute_ed25519_jwk_thumbprint(&raw_pub);
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(&kid, &pem)
        .map_err(|e| format!("ring: {e}"))?;
    let now = Utc::now();
    let (_, token) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "lic-w4g".to_string(),
            license_key: "key-w4g".to_string(),
            company_name: "Wave4G".to_string(),
            user_limit: Some(100),
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now + ChronoDuration::days(30)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: None,
            environment: None,
            can_be_white_labelled: Some(white_label),
        },
    )
    .map_err(|e| format!("sign: {e}"))?;
    Ok(Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            db_token: Some(token),
            enterprise_edition_first_seen_at: Some(now - ChronoDuration::days(1)),
            ..LicenseInputs::default()
        })),
        ring,
    )))
}

async fn send(
    router: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for &(k, v) in headers {
        builder = builder.header(k, v);
    }
    let req = match body {
        Some(v) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&v)?))?,
        None => builder.body(Body::empty())?,
    };
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    Ok((status, val))
}

#[test]
fn team_compliance_evaluator_covers_all_14_rules_channels_opt_outs_and_warnings() {
    // Channel enum helpers
    for ch in ALL_CHANNELS {
        assert_eq!(ComplianceChannel::parse(ch.as_str()), Some(ch));
        assert!(!ch.label().is_empty());
        assert!(!ch.method_missing_sentence().is_empty());
        assert!(!ch.unusable_target().is_empty());
    }
    assert_eq!(ComplianceChannel::parse("NoSuchChannel"), None);
    assert!(rule_definition("UnknownRule").is_none());
    assert_eq!(
        normalize_channels(&[
            ComplianceChannel::Webhook,
            ComplianceChannel::Call,
            ComplianceChannel::Call
        ]),
        vec![ComplianceChannel::Call, ComplianceChannel::Webhook]
    );

    let team_id = Uuid::new_v4();
    let u_ok = Uuid::new_v4();
    let u_bad = Uuid::new_v4();
    let u_other = Uuid::new_v4();

    let inc_sev_crit_id = Uuid::new_v4();
    let inc_sev_warn_id = Uuid::new_v4();
    let alert_sev_p1_id = Uuid::new_v4();
    let inc_sevs = vec![
        TeamComplianceSeverityJson {
            id: inc_sev_crit_id.to_string(),
            name: "Critical".to_string(),
            color: Some("#ff0000".to_string()),
        },
        TeamComplianceSeverityJson {
            id: inc_sev_warn_id.to_string(),
            name: "Warning".to_string(),
            color: Some("#ffaa00".to_string()),
        },
    ];
    let alert_sevs = vec![TeamComplianceSeverityJson {
        id: alert_sev_p1_id.to_string(),
        name: "P1".to_string(),
        color: Some("#cc0000".to_string()),
    }];

    // Prepare verified methods for u_ok on all 10 channels, unverified on Call for u_bad, and a foreign email for u_other.
    let mut methods_by_channel: HashMap<ComplianceChannel, HashMap<Uuid, MethodRecord>> =
        HashMap::new();
    let mut ok_method_ids = HashMap::new();
    for ch in ALL_CHANNELS {
        if ch == ComplianceChannel::CustomChannel {
            continue;
        }
        let mid = Uuid::new_v4();
        ok_method_ids.insert(ch, mid);
        let mut map = HashMap::new();
        map.insert(
            mid,
            MethodRecord {
                user_id: Some(u_ok),
                is_verified: true,
            },
        );
        methods_by_channel.insert(ch, map);
    }
    let bad_unverified_call = Uuid::new_v4();
    methods_by_channel
        .entry(ComplianceChannel::Call)
        .or_default()
        .insert(
            bad_unverified_call,
            MethodRecord {
                user_id: Some(u_bad),
                is_verified: false,
            },
        );
    methods_by_channel
        .entry(ComplianceChannel::Call)
        .or_default()
        .insert(
            Uuid::new_v4(),
            MethodRecord {
                user_id: None,
                is_verified: true,
            },
        );
    let bad_verified_sms = Uuid::new_v4();
    methods_by_channel
        .entry(ComplianceChannel::Sms)
        .or_default()
        .insert(
            bad_verified_sms,
            MethodRecord {
                user_id: Some(u_bad),
                is_verified: true,
            },
        );
    let foreign_email = Uuid::new_v4();
    methods_by_channel
        .entry(ComplianceChannel::Email)
        .or_default()
        .insert(
            foreign_email,
            MethodRecord {
                user_id: Some(u_other),
                is_verified: true,
            },
        );
    let custom_on_id = Uuid::new_v4();
    let custom_off_id = Uuid::new_v4();

    // Build all 10 method rules + 4 on-call rules + edge-case rules (unknown, disabled, severitiesDeleted, custom-only).
    let mut rules: Vec<ComplianceRuleInput> = [
        "HasNotificationEmailMethod",
        "HasNotificationSMSMethod",
        "HasNotificationCallMethod",
        "HasNotificationPushMethod",
        "HasNotificationWhatsAppMethod",
        "HasNotificationTelegramMethod",
        "HasNotificationSlackMethod",
        "HasNotificationMicrosoftTeamsMethod",
        "HasNotificationMattermostMethod",
        "HasNotificationWebhookMethod",
    ]
    .into_iter()
    .map(|rt| ComplianceRuleInput {
        setting_id: Uuid::new_v4(),
        rule_type: rt.to_string(),
        enabled: true,
        notification_channels: Vec::new(),
        incident_severities: Vec::new(),
        alert_severities: Vec::new(),
        severities_deleted: false,
    })
    .collect();

    // On-call rules:
    // 1. Incident on-call (no channels, all severities) -> u_ok covered (rule+opt-out), u_bad missing Warning.
    rules.push(ComplianceRuleInput {
        setting_id: Uuid::new_v4(),
        rule_type: "HasIncidentOnCallRules".to_string(),
        enabled: true,
        notification_channels: Vec::new(),
        incident_severities: Vec::new(),
        alert_severities: Vec::new(),
        severities_deleted: false,
    });
    // 2. Incident on-call WITH channels [Call, SMS, Telegram, WhatsApp, CustomChannel] on [Critical, Warning]:
    //    triggers multi-channel switched-off prose (3 channels) + WhatsApp switched off!
    rules.push(ComplianceRuleInput {
        setting_id: Uuid::new_v4(),
        rule_type: "HasIncidentOnCallRules".to_string(),
        enabled: true,
        notification_channels: vec![
            ComplianceChannel::Call,
            ComplianceChannel::Sms,
            ComplianceChannel::Telegram,
            ComplianceChannel::WhatsApp,
            ComplianceChannel::Webhook,
            ComplianceChannel::CustomChannel,
        ],
        incident_severities: inc_sevs.clone(),
        alert_severities: Vec::new(),
        severities_deleted: false,
    });
    // 3. Alert on-call (no channels, scoped to P1) + Alert episode on-call (Call+SMS, 2 switched-off channels prose!)
    rules.push(ComplianceRuleInput {
        setting_id: Uuid::new_v4(),
        rule_type: "HasAlertOnCallRules".to_string(),
        enabled: true,
        notification_channels: Vec::new(),
        incident_severities: Vec::new(),
        alert_severities: alert_sevs.clone(),
        severities_deleted: false,
    });
    rules.push(ComplianceRuleInput {
        setting_id: Uuid::new_v4(),
        rule_type: "HasAlertEpisodeOnCallRules".to_string(),
        enabled: true,
        notification_channels: vec![ComplianceChannel::Call, ComplianceChannel::Sms],
        incident_severities: Vec::new(),
        alert_severities: Vec::new(),
        severities_deleted: false,
    });
    // 4. Incident episode on-call (disabled -> skipped with 0 warnings)
    rules.push(ComplianceRuleInput {
        setting_id: Uuid::new_v4(),
        rule_type: "HasIncidentEpisodeOnCallRules".to_string(),
        enabled: false,
        notification_channels: vec![ComplianceChannel::Call],
        incident_severities: Vec::new(),
        alert_severities: Vec::new(),
        severities_deleted: false,
    });
    // 5. Unknown rule type -> warning `unknownRuleType`
    rules.push(ComplianceRuleInput {
        setting_id: Uuid::new_v4(),
        rule_type: "FutureUnknownRule".to_string(),
        enabled: true,
        notification_channels: Vec::new(),
        incident_severities: Vec::new(),
        alert_severities: Vec::new(),
        severities_deleted: false,
    });
    // 6. Severities deleted -> warning `severitiesDeleted`
    rules.push(ComplianceRuleInput {
        setting_id: Uuid::new_v4(),
        rule_type: "HasIncidentOnCallRules".to_string(),
        enabled: true,
        notification_channels: Vec::new(),
        incident_severities: Vec::new(),
        alert_severities: Vec::new(),
        severities_deleted: true,
    });

    // Notification rules:
    let mut nr_ok_crit = ok_method_ids.clone();
    nr_ok_crit.insert(ComplianceChannel::CustomChannel, custom_on_id);
    let notification_rules = vec![
        // u_ok: full incident rule for Critical + opt-out for Warning (satisfies no-channel, NOT channel rule!)
        NotificationRuleInput {
            user_id: u_ok,
            rule_type: "When incident on-call policy is executed".to_string(),
            incident_severity_id: Some(inc_sev_crit_id),
            alert_severity_id: None,
            is_opt_out: false,
            method_ids: nr_ok_crit,
        },
        NotificationRuleInput {
            user_id: u_ok,
            rule_type: "When incident on-call policy is executed".to_string(),
            incident_severity_id: Some(inc_sev_warn_id),
            alert_severity_id: None,
            is_opt_out: true,
            method_ids: HashMap::new(),
        },
        // u_ok: alert rule for P1
        NotificationRuleInput {
            user_id: u_ok,
            rule_type: "When alert on-call policy is executed".to_string(),
            incident_severity_id: None,
            alert_severity_id: Some(alert_sev_p1_id),
            is_opt_out: false,
            method_ids: HashMap::from([(
                ComplianceChannel::Call,
                *ok_method_ids
                    .get(&ComplianceChannel::Call)
                    .unwrap_or(&Uuid::nil()),
            )]),
        },
        // u_bad: Critical has unverified Call + verified SMS paired with FOREIGN email (refused!) + disabled CustomChannel
        NotificationRuleInput {
            user_id: u_bad,
            rule_type: "When incident on-call policy is executed".to_string(),
            incident_severity_id: Some(inc_sev_crit_id),
            alert_severity_id: None,
            is_opt_out: false,
            method_ids: HashMap::from([
                (ComplianceChannel::Call, bad_unverified_call),
                (ComplianceChannel::Sms, bad_verified_sms),
                (ComplianceChannel::Email, foreign_email),
                (ComplianceChannel::Webhook, Uuid::new_v4()),
                (ComplianceChannel::CustomChannel, custom_off_id),
            ]),
        },
        // Non-on-call rule type ignored cleanly
        NotificationRuleInput {
            user_id: u_ok,
            rule_type: "When user goes on call".to_string(),
            incident_severity_id: Some(inc_sev_crit_id),
            alert_severity_id: None,
            is_opt_out: false,
            method_ids: HashMap::new(),
        },
    ];

    let input = TeamComplianceInput {
        team_id,
        team_name: "".to_string(), // exercises "Unknown Team" fallback
        evaluated_at: Utc::now(),
        invited_member_count: 2,
        rules,
        members: vec![
            ComplianceMemberInput {
                user_id: u_ok,
                name: Some("Alice".to_string()),
                email: "alice@example.com".to_string(),
                profile_picture_id: Some(Uuid::new_v4()),
            },
            // Duplicate member row -> deduplicated
            ComplianceMemberInput {
                user_id: u_ok,
                name: Some("Alice".to_string()),
                email: "alice@example.com".to_string(),
                profile_picture_id: None,
            },
            // Empty name + empty email -> "Unknown User"
            ComplianceMemberInput {
                user_id: u_bad,
                name: Some("   ".to_string()),
                email: "".to_string(),
                profile_picture_id: None,
            },
        ],
        project_incident_severities: inc_sevs.clone(),
        project_alert_severities: alert_sevs.clone(),
        notification_rules,
        methods_by_channel,
        project_switches: ProjectChannelSwitches::default(), // all 4 off -> single, 2-item, 3-item & WhatsApp warnings!
        custom_channels: CustomChannelAvailability {
            is_active: true,
            enabled_ids: HashSet::from([custom_on_id]),
        },
    };

    let status = evaluate_team_compliance(&input);
    assert_eq!(status.team_name, "Unknown Team");
    assert_eq!(status.invited_member_count, 2);
    assert_eq!(status.user_compliance_statuses.len(), 2);
    assert_eq!(status.user_compliance_statuses[1].user_name, "Unknown User");

    // Verify u_ok optedOut on Warning for channel-specific incident rule, and passed all 10 method rules.
    let ok_issues = &status.user_compliance_statuses[0].non_compliant_rules;
    assert!(ok_issues
        .iter()
        .any(|i| i.findings.iter().any(|f| f.kind == "optedOut")));
    // Verify u_bad hit methodMissing, missingRules, unusableChannelRule, refusedChannelRule, noChannelRule!
    let bad_kinds: HashSet<&str> = status.user_compliance_statuses[1]
        .non_compliant_rules
        .iter()
        .flat_map(|i| i.findings.iter().map(|f| f.kind.as_str()))
        .collect();
    for expected in [
        "methodMissing",
        "missingRules",
        "unusableChannelRule",
        "refusedChannelRule",
        "noChannelRule",
    ] {
        assert!(
            bad_kinds.contains(expected),
            "missing finding kind {expected}"
        );
    }

    // Exercise CustomChannel unavailable warnings: both customChannelsNotActive and noCustomChannelOn!
    for (is_active, expected_warn) in [
        (false, "customChannelsNotActive"),
        (true, "noCustomChannelOn"),
    ] {
        let custom_input = TeamComplianceInput {
            team_id,
            team_name: "CustomOnly".to_string(),
            evaluated_at: Utc::now(),
            invited_member_count: 0,
            rules: vec![ComplianceRuleInput {
                setting_id: Uuid::new_v4(),
                rule_type: "HasIncidentOnCallRules".to_string(),
                enabled: true,
                notification_channels: vec![ComplianceChannel::CustomChannel],
                incident_severities: Vec::new(),
                alert_severities: Vec::new(),
                severities_deleted: false,
            }],
            members: vec![ComplianceMemberInput {
                user_id: u_ok,
                name: None,
                email: "only-email@example.com".to_string(),
                profile_picture_id: None,
            }],
            project_incident_severities: inc_sevs.clone(),
            project_alert_severities: alert_sevs.clone(),
            notification_rules: Vec::new(),
            methods_by_channel: HashMap::new(),
            project_switches: ProjectChannelSwitches {
                call: true,
                sms: true,
                whatsapp: true,
                telegram: true,
            },
            custom_channels: CustomChannelAvailability {
                is_active,
                enabled_ids: HashSet::new(),
            },
        };
        let out = evaluate_team_compliance(&custom_input);
        assert_eq!(
            out.user_compliance_statuses[0].user_name,
            "only-email@example.com"
        );
        assert!(out.user_compliance_statuses[0].is_compliant);
        assert_eq!(
            out.compliance_settings[0].channels_not_checked,
            vec!["CustomChannel"]
        );
        assert_eq!(
            out.compliance_settings[0].warning_details[0].kind,
            expected_warn
        );
    }
}

#[test]
fn help_and_support_and_white_label_pure_rules_cover_all_validations() {
    // All HelpItem & HelpChoice roundtrips
    for item in HELP_ITEMS {
        assert_eq!(HelpItem::parse(item.as_str()), Some(item));
        assert!(!item.seed_env_var().is_empty());
        assert!(!item.allowed_choices().is_empty());
    }
    assert_eq!(HelpItem::parse("unknown"), None);
    for ch in [
        HelpChoice::Default,
        HelpChoice::Email,
        HelpChoice::Link,
        HelpChoice::Text,
        HelpChoice::Hidden,
    ] {
        assert_eq!(HelpChoice::parse(ch.as_str()), Some(ch));
    }
    assert_eq!(HelpChoice::parse("bogus"), None);

    // Email validation
    assert_eq!(
        validate_help_email(Some(&json!("  Ops@Example.COM "))),
        Ok("ops@example.com".to_string())
    );
    assert!(validate_help_email(None).is_err());
    assert!(validate_help_email(Some(&json!("   "))).is_err());
    assert!(validate_help_email(Some(&json!("no-at-sign"))).is_err());
    assert!(validate_help_email(Some(&json!("a@b@c.com"))).is_err());
    assert!(validate_help_email(Some(&json!("a@nodot"))).is_err());
    assert!(validate_help_email(Some(&json!("a@bad..com"))).is_err());
    assert!(validate_help_email(Some(&json!("Name <ops@example.com>"))).is_err());
    assert!(validate_help_email(Some(&json!("ops\x07@example.com"))).is_err());

    // Link validation
    assert!(validate_help_link(Some(&json!("https://help.example.com/desk"))).is_ok());
    assert!(validate_help_link(Some(&json!("http://help.example.com"))).is_ok());
    assert!(validate_help_link(Some(&json!("mailto:help@example.com"))).is_ok());
    assert!(validate_help_link(None).is_err());
    assert!(
        validate_help_link(Some(&json!(format!("https://a.com/{}", "x".repeat(2005))))).is_err()
    );
    assert!(validate_help_link(Some(&json!("javascript:alert(1)"))).is_err());
    assert!(validate_help_link(Some(&json!("data:text/html,hi"))).is_err());
    assert!(validate_help_link(Some(&json!("not a url"))).is_err());
    assert!(validate_help_link(Some(&json!("https://help.example.com/with space"))).is_err());
    assert!(validate_help_link(Some(&json!("https://user:pass@example.com"))).is_err());
    assert!(validate_help_link(Some(&json!("mailto:bad-address"))).is_err());

    // Invite message validation
    assert_eq!(
        validate_invite_message(Some(&json!("  Line 1\r\n\tLine 2  \n"))).ok(),
        Some("Line 1\n Line 2".to_string())
    );
    assert!(validate_invite_message(None).is_err());
    assert!(validate_invite_message(Some(&json!("x".repeat(1005)))).is_err());
    assert!(validate_invite_message(Some(&json!("<b>nope</b>"))).is_err());
    assert!(validate_invite_message(Some(&json!("ctrl\x07char"))).is_err());

    // read_help_item_change & apply_help_item_change
    assert!(read_help_item_change(&json!({"item": "nope", "choice": "hidden"})).is_err());
    assert!(read_help_item_change(&json!({"item": "gitHub", "choice": "link"})).is_err());
    let ch1 = read_help_item_change(&json!({
        "item": "supportEmail",
        "choice": "email",
        "value": "help@acme.test"
    }))
    .ok();
    let ch2 = read_help_item_change(&json!({
        "item": "gitHub",
        "choice": "hidden"
    }))
    .ok();
    let ch3 = read_help_item_change(&json!({
        "item": "inviteMessage",
        "choice": "text",
        "value": "Ask IT for access."
    }))
    .ok();
    assert!(ch1.is_some() && ch2.is_some() && ch3.is_some());
    if let (Some(c1), Some(c2), Some(c3)) = (ch1, ch2, ch3) {
        let s1 = apply_help_item_change(None, &c1);
        let s2 = apply_help_item_change(Some(&s1), &c2);
        let s3 = apply_help_item_change(Some(&s2), &c3);
        let cfg = read_help_and_support_settings(Some(&s3));
        let links = to_help_and_support_json(&cfg, &HELP_AND_SUPPORT_LINKS_ITEMS);
        assert_eq!(links["supportEmail"]["value"], "help@acme.test");
        assert_eq!(links["gitHub"]["choice"], "hidden");
        assert!(links.get("inviteMessage").is_none());
    }
    // Invalid stored value is sanitized back to default; empty config serializes to `{}`.
    assert_eq!(
        to_help_and_support_json(&BTreeMap::new(), &HELP_ITEMS),
        json!({})
    );
    let sanitized = read_help_and_support_settings(Some(&json!({
        "chat": {"choice": "link", "value": "javascript:alert(1)"}
    })));
    assert_eq!(sanitized[&HelpItem::Chat].choice, HelpChoice::Default);

    // Seeding from env
    let empty_env = EnvSource::new();
    assert!(to_seeded_help_and_support_json(&read_help_and_support_seed(&empty_env)).is_none());
    let seed_env = EnvSource::from_pairs([
        ("HELP_AND_SUPPORT_SUPPORT_EMAIL", "desk@acme.test"),
        ("HELP_AND_SUPPORT_CHAT", "https://chat.acme.test"),
        ("HELP_AND_SUPPORT_REQUEST_DEMO", "shown"),
        ("HELP_AND_SUPPORT_GITHUB", "false"),
        (
            "HELP_AND_SUPPORT_GIVE_FEEDBACK",
            "https://feedback.acme.test",
        ),
        ("HELP_AND_SUPPORT_HELP_LINK", "hidden"),
        ("HELP_AND_SUPPORT_MOBILE_APP", "default"),
        ("HELP_AND_SUPPORT_INVITE_MESSAGE", "Contact IT."),
    ]);
    let seed = read_help_and_support_seed(&seed_env);
    assert!(seed.problems.is_empty());
    let seeded_json = to_seeded_help_and_support_json(&seed);
    assert!(seeded_json.is_some());
    assert!(read_seeded_items(seeded_json.as_ref()).contains(&HelpItem::SupportEmail));
    assert!(read_seeded_items(None).is_empty());
    // Changing one seeded item removes ONLY that item from seededFromConfiguration
    if let (Some(ref sj), Ok(chg)) = (
        &seeded_json,
        read_help_item_change(&json!({"item": "supportEmail", "choice": "default"})),
    ) {
        let updated = apply_help_item_change(Some(sj), &chg);
        let remaining = read_seeded_items(Some(&updated));
        assert!(!remaining.contains(&HelpItem::SupportEmail));
        assert!(remaining.contains(&HelpItem::Chat));
    }

    // Seed problems (switch bad word, non-hideable inviteMessage, bad email/feedback email, empty)
    let bad_seed_env = EnvSource::from_pairs([
        ("HELP_AND_SUPPORT_SUPPORT_EMAIL", "   "),
        ("HELP_AND_SUPPORT_REQUEST_DEMO", "maybe"),
        ("HELP_AND_SUPPORT_INVITE_MESSAGE", "hidden"),
        ("HELP_AND_SUPPORT_GIVE_FEEDBACK", "not-an-email"),
        ("HELP_AND_SUPPORT_CHAT", "javascript:evil()"),
    ]);
    let bad_seed = read_help_and_support_seed(&bad_seed_env);
    assert_eq!(bad_seed.problems.len(), 4);
    let ans = build_help_and_support_answer(
        seeded_json.as_ref(),
        false,
        Some(" admin@acme.test ".to_string()),
        true,
        true,
        &bad_seed_env,
    );
    assert_eq!(
        ans.admin_notification_email.as_deref(),
        Some("admin@acme.test")
    );
    assert_eq!(ans.seed_problems.len(), 4);

    // White-label helpers
    for kind in [
        SniffedImageKind::Png,
        SniffedImageKind::Jpeg,
        SniffedImageKind::Gif,
        SniffedImageKind::Webp,
        SniffedImageKind::Ico,
        SniffedImageKind::Svg,
    ] {
        assert!(!image_extension(kind).is_empty());
    }
    assert_eq!(
        BrandingImageKind::Logo.public_path(None),
        "/api/branding/logo"
    );
    assert_eq!(BrandingImageKind::DarkLogo.file_stem(), "logo-dark");
    assert_eq!(BrandingImageKind::Favicon.file_stem(), "favicon");
    assert!(validate_product_name("AcmeOps").is_ok());
    assert!(validate_product_name(&"a".repeat(51)).is_err());
    assert!(validate_product_name("Bad<Name>").is_err());
    assert!(validate_website_url("https://acme.example").is_ok());
    assert!(validate_website_url(&format!("https://a.co/{}", "x".repeat(500))).is_err());
    assert!(validate_website_url("ftp://acme.example").is_err());
    assert!(validate_website_url("https://user:pass@acme.example").is_err());
    assert!(validate_website_url("https://[invalid").is_err());

    let now = Utc::now();
    let png_url = format!("data:image/png;base64,{PNG_1X1_B64}");
    let cur = BrandingSettings::default();
    assert!(apply_white_label_update(&cur, b"[]", now).is_err());
    assert!(apply_white_label_update(&cur, b"{}", now).is_err());
    assert!(apply_white_label_update(&cur, br#"{"productName":123}"#, now).is_err());
    assert!(apply_white_label_update(&cur, br#"{"logo":123}"#, now).is_err());
    let updated = apply_white_label_update(
        &cur,
        serde_json::to_string(&json!({
            "productName": "Acme",
            "websiteUrl": "https://acme.test",
            "logo": png_url,
            "darkLogo": png_url,
            "favicon": png_url,
        }))
        .unwrap_or_default()
        .as_bytes(),
        now,
    )
    .ok();
    assert!(updated.is_some());
    if let Some(u) = updated {
        // Clearing with null & empty string leaves other fields intact
        let cleared = apply_white_label_update(
            &u,
            br#"{"productName":null,"websiteUrl":"","logo":"","darkLogo":null,"favicon":null}"#,
            now,
        )
        .ok();
        assert!(cleared.is_some());
        if let Some(c) = cleared {
            let resp = to_white_label_settings_response(&c);
            assert!(resp["productName"].is_null());
            assert!(resp["websiteUrl"].is_null());
            assert!(resp["logo"].is_null());
        }
        // Corrupt stored logo serializes as null cleanly
        let mut corrupt = u;
        corrupt.logo_data_url = Some("not-a-data-url".to_string());
        let resp = to_white_label_settings_response(&corrupt);
        assert!(resp["logo"].is_null());
    }
}

/// A master admin may choose two or three pictures at once.
#[test]
fn a_refused_picture_is_named_and_says_what_is_taken_instead() {
    let url = |bytes: &[u8]| format!("data:image/png;base64,{}", BASE64_STD.encode(bytes));
    let of_size = |bytes: usize| url("x".repeat(bytes).as_bytes());
    let save = |change: Value| {
        let change = change.to_string();
        let saved =
            apply_white_label_update(&BrandingSettings::default(), change.as_bytes(), Utc::now());
        saved.err()
    };
    for (picture, sent, sentence) in [
        (
            "logo",
            url(b"II*\0 a TIFF"),
            "The logo must be a PNG, JPEG, GIF, WebP or SVG image.",
        ),
        (
            "favicon",
            url(b"%PDF-1.7"),
            "The browser tab icon must be a PNG, JPEG, GIF, WebP, SVG or ICO image.",
        ),
        (
            "darkLogo",
            url(b"\0\0\x01\0\x01\0"),
            "The logo for dark backgrounds must be a PNG, JPEG, GIF, WebP or SVG image.",
        ),
        (
            "darkLogo",
            url(b"<svg><script>draw()</script></svg>"),
            "The logo for dark backgrounds is an SVG with scripts, event handlers or embedded HTML in it. Remove them, or upload a PNG instead.",
        ),
        (
            "favicon",
            of_size(128 * 1024 + 1),
            "The browser tab icon must be 128 KB or smaller.",
        ),
        (
            "logo",
            of_size(512 * 1024 + 1),
            "The logo must be 512 KB or smaller.",
        ),
        (
            "logo",
            "data:image/png;base64,%".to_string(),
            "The logo could not be read. Upload the image again.",
        ),
    ] {
        let refused = save(json!({ "productName": "Acme", picture: sent }));
        assert_eq!(refused.as_deref(), Some(sentence));
    }
    let refused = save(json!({ "favicon": 123 }));
    let unreadable = "The browser tab icon could not be read. Upload the image again.";
    assert_eq!(refused.as_deref(), Some(unreadable));
}

/// What a start with these variables says about them in the server's log.
async fn said_at_a_start(store: &PgGovernanceStore, variables: &[(&str, &str)]) -> Vec<String> {
    let log = CapturedLog::default();
    let listening = log.listen();
    let env = EnvSource::from_pairs(variables.iter().copied());
    store.seed_help_and_support_from_env(&env).await;
    drop(listening);
    let lines = log.lines().into_iter();
    lines
        .filter(|line| line.contains("Help and Support"))
        .collect()
}

/// Who runs the server from Helm often never opens the page that lists them.
#[tokio::test]
async fn the_log_says_which_configured_help_and_support_values_are_not_used() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let store = PgGovernanceStore::new(pool.clone(), ch, None);
    let email = "HELP_AND_SUPPORT_SUPPORT_EMAIL";
    let chat = "HELP_AND_SUPPORT_CHAT";
    let git_hub = "HELP_AND_SUPPORT_GITHUB";

    // OneUptime's own default is nothing to save: a value set later is still taken over.
    let said = said_at_a_start(&store, &[(git_hub, "shown"), (chat, "")]).await;
    assert!(said.is_empty(), "{said:?}");

    let chosen = (chat, "https://chat.example.com/help");
    let said = said_at_a_start(&store, &[(email, "the desk"), chosen, (git_hub, "hidden")]).await;
    assert_eq!(
        said,
        [
            "WARN HELP_AND_SUPPORT_SUPPORT_EMAIL in this server's configuration was not used for Admin Dashboard > Settings > Help and Support: Enter one email address, written as name@example.com, without a name or angle brackets.",
            "INFO Admin Dashboard > Settings > Help and Support was set from this server's configuration. Changes made on that page are kept from now on.",
        ]
    );
    let said = said_at_a_start(&store, &[(email, ""), chosen, (git_hub, "hidden")]).await;
    assert!(said.is_empty(), "nothing has changed: {said:?}");

    let changed = [(email, "desk@example.com"), chosen, (git_hub, "shown")];
    let not_applied = "INFO Not applied from this server's configuration: HELP_AND_SUPPORT_SUPPORT_EMAIL, HELP_AND_SUPPORT_GITHUB. Admin Dashboard > Settings > Help and Support holds other values since it was first saved. Change them on that page.";
    assert_eq!(said_at_a_start(&store, &changed).await, [not_applied]);

    pool.close().await;
    let said = said_at_a_start(&store, &changed).await;
    let failed = "ERROR Could not set Admin Dashboard > Settings > Help and Support from this server's configuration; it is tried again when the server next starts.";
    assert!(
        matches!(&said[..], [line] if line.starts_with(failed)),
        "{said:?}"
    );
    Ok(())
}

/// The help page of a new server says what the server's configuration does: a value that is no
/// address keeps none of the others from it. What the page was given once stays, whatever the
/// configuration says at a later start.
#[tokio::test]
async fn the_help_page_is_filled_once_from_what_is_configured() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let store = PgGovernanceStore::new(pool, ch, None);
    for (email, chat, is_taken_over) in [
        ("the desk", "https://chat.example.com/help", true),
        ("desk@example.com", "https://chat.example.com/other", false),
    ] {
        let env = EnvSource::from_pairs([
            ("HELP_AND_SUPPORT_SUPPORT_EMAIL", email),
            ("HELP_AND_SUPPORT_CHAT", chat),
        ]);
        let taken_over = store.seed_help_and_support_from_env(&env).await;
        assert_eq!(taken_over, is_taken_over, "{email}");
        let page = store.build_help_and_support_answer(false, false).await?;
        assert_eq!(
            page.settings["chat"]["value"],
            "https://chat.example.com/help"
        );
        assert_eq!(page.settings.get("supportEmail"), None, "{email}");
    }
    Ok(())
}

#[tokio::test]
async fn live_pg_team_compliance_branding_and_help_and_support_parity() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let ids = Identities::new();
    let license = make_license_provider(true)?;
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:58123"))?;
    let store = Arc::new(PgGovernanceStore::new(pool.clone(), ch, None));

    // Seed HelpAndSupport from env on first boot (when helpAndSupport IS NULL) -> returns true, second time -> false!
    let seed_env = EnvSource::from_pairs([
        ("HELP_AND_SUPPORT_SUPPORT_EMAIL", "seeded@acme.test"),
        ("HELP_AND_SUPPORT_CHAT", "https://chat.acme.test/room"),
    ]);
    store.set_backup_env(seed_env.clone());
    assert!(store.seed_help_and_support_from_env(&seed_env).await);
    assert!(!store.seed_help_and_support_from_env(&seed_env).await);

    // Seed empty env -> false
    assert!(
        !store
            .seed_help_and_support_from_env(&EnvSource::new())
            .await
    );

    let state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license: Arc::clone(&license),
        cluster_key: ClusterKeyAuthorization::in_memory(None, "unused"),
        store: Arc::clone(&store),
    });
    let admin_hdr = ids.master_admin()?;

    // Help & Support GET returns full HelpAndSupportAnswerJSON with seeded items, then POST merges 1 item!
    let hs = build_pg_help_and_support_router(Arc::clone(&state), ids.auth());
    let (st, ans) = send(
        &hs,
        "GET",
        "/global-config/help-and-support",
        &[admin_hdr],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ans["settings"]["supportEmail"]["value"], "seeded@acme.test");
    assert_eq!(
        ans["settings"]["chat"]["value"],
        "https://chat.acme.test/room"
    );
    assert_eq!(ans["seededItems"], json!(["supportEmail", "chat"]));
    assert_eq!(ans["isProductRenamed"], false);

    // Invalid POST returns 400 with exact refusal message and leaves stored values intact.
    let (st, _) = send(
        &hs,
        "POST",
        "/global-config/help-and-support",
        &[admin_hdr],
        Some(json!({"item": "chat", "choice": "link", "value": "javascript:alert(1)"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Valid POST changes ONLY helpLink; supportEmail and chat stay untouched!
    let (st, merged) = send(
        &hs,
        "POST",
        "/global-config/help-and-support",
        &[admin_hdr],
        Some(json!({"item": "helpLink", "choice": "link", "value": "https://help.acme.test"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        merged["settings"]["supportEmail"]["value"],
        "seeded@acme.test"
    );
    assert_eq!(
        merged["settings"]["chat"]["value"],
        "https://chat.acme.test/room"
    );
    assert_eq!(
        merged["settings"]["helpLink"]["value"],
        "https://help.acme.test"
    );

    // White-label branding PUT sets productName -> isProductRenamed becomes true on HelpAndSupport!
    let wl = build_pg_white_label_router(Arc::clone(&state), ids.auth());
    let (st, _) = send(
        &wl,
        "PUT",
        "/branding/settings",
        &[admin_hdr],
        Some(json!({"productName": "AcmeStatus"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, ans2) = send(
        &hs,
        "GET",
        "/global-config/help-and-support",
        &[admin_hdr],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ans2["isProductRenamed"], true);

    // Also verify unentitled branding makes isProductRenamed false.
    let unentitled_state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license: make_license_provider(false)?,
        cluster_key: ClusterKeyAuthorization::in_memory(None, "unused"),
        store: Arc::clone(&store),
    });
    let hs_unent = build_pg_help_and_support_router(unentitled_state, ids.auth());
    let (st, ans3) = send(
        &hs_unent,
        "GET",
        "/global-config/help-and-support",
        &[admin_hdr],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ans3["isProductRenamed"], false);

    // Exercise `canSendEmail` across all supported email providers (env & DB) and health states
    // (`ServerSendingStatus.canSendEmailPubliclyFrom`, A5-T5-10).
    // 1. Incomplete SMTP env (missing GLOBAL_EMAIL_SERVER_TYPE / port / from name) -> false.
    store.set_backup_env(EnvSource::from_pairs([
        ("GLOBAL_EMAIL_SMTP_HOST", "smtp.env.test"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "noreply@env.test"),
    ]));
    assert!(
        !store
            .build_help_and_support_answer(false, false)
            .await?
            .can_send_email
    );
    // 2. Complete SMTP env -> true.
    store.set_backup_env(EnvSource::from_pairs([
        ("GLOBAL_EMAIL_SERVER_TYPE", "Custom SMTP"),
        ("GLOBAL_EMAIL_SMTP_HOST", "smtp.env.test"),
        ("GLOBAL_EMAIL_SMTP_PORT", "587"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "noreply@env.test"),
        ("GLOBAL_EMAIL_FROM_NAME", "Acme Alerts"),
    ]));
    assert!(
        store
            .build_help_and_support_answer(false, false)
            .await?
            .can_send_email
    );
    // 3. Env non-SMTP provider (Resend) -> true.
    store.set_backup_env(EnvSource::from_pairs([
        ("GLOBAL_EMAIL_SERVER_TYPE", "Resend"),
        ("GLOBAL_EMAIL_RESEND_API_KEY", "re_test_123"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "noreply@resend.test"),
    ]));
    assert!(
        store
            .build_help_and_support_answer(false, false)
            .await?
            .can_send_email
    );
    store.set_backup_env(EnvSource::new());
    // 4. DB SendGrid -> true.
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Sendgrid',
               "sendgridApiKey" = 'SG.test',
               "sendgridFromEmail" = 'noreply@sg.test',
               "sendgridFromName" = 'Acme'
           WHERE _id = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    assert!(
        store
            .build_help_and_support_answer(false, false)
            .await?
            .can_send_email
    );
    // 5. DB Amazon SES (IAM Role) -> true.
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Amazon SES',
               "amazonSesAuthenticationType" = 'Server IAM Role',
               "amazonSesRegion" = 'us-east-1',
               "amazonSesFromEmail" = 'noreply@ses.test'
           WHERE _id = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    assert!(
        store
            .build_help_and_support_answer(false, false)
            .await?
            .can_send_email
    );
    // 6. DB Mailgun -> true.
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Mailgun',
               "mailgunApiKey" = 'key-mg',
               "mailgunDomain" = 'mg.acme.test',
               "mailgunFromEmail" = 'noreply@mg.acme.test'
           WHERE _id = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    assert!(
        store
            .build_help_and_support_answer(false, false)
            .await?
            .can_send_email
    );
    // 7. DB Postmark -> true.
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Postmark',
               "postmarkServerToken" = 'pm-tok',
               "postmarkFromEmail" = 'noreply@pm.test'
           WHERE _id = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    assert!(
        store
            .build_help_and_support_answer(false, false)
            .await?
            .can_send_email
    );
    // 8. DB Resend -> true.
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Resend',
               "resendApiKey" = 're_db',
               "resendFromEmail" = 'noreply@resend.test'
           WHERE _id = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    assert!(
        store
            .build_help_and_support_answer(false, false)
            .await?
            .can_send_email
    );
    // 9. DB Microsoft Graph -> true.
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "emailServerType" = 'Custom SMTP',
               "smtpTransportType" = 'Microsoft Graph',
               "smtpFromEmail" = 'noreply@graph.test',
               "smtpFromName" = 'Graph',
               "smtpClientId" = 'cid',
               "smtpClientSecret" = 'csec',
               "smtpTokenUrl" = 'https://login.microsoftonline.com/t/oauth2/v2.0/token',
               "smtpScope" = 'https://graph.microsoft.com/.default'
           WHERE _id = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    assert!(
        store
            .build_help_and_support_answer(false, false)
            .await?
            .can_send_email
    );
    // 10. Failing health with no prior success -> false, then soft-deleted GlobalConfig -> false.
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "serverSendingHealth" = '{"email":{"failingSince":"2026-01-01T00:00:00Z"}}'::jsonb
           WHERE _id = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    assert!(
        !store
            .build_help_and_support_answer(false, false)
            .await?
            .can_send_email
    );
    sqlx::query(r#"UPDATE "GlobalConfig" SET "deletedAt" = NOW() WHERE _id = $1"#)
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
    assert!(
        !store
            .build_help_and_support_answer(false, false)
            .await?
            .can_send_email
    );
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "deletedAt" = NULL, "serverSendingHealth" = NULL,
               "smtpTransportType" = 'SMTP', "smtpHost" = 'smtp.db.test', "smtpPort" = 587
           WHERE _id = $1"#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    assert!(
        store
            .build_help_and_support_answer(false, false)
            .await?
            .can_send_email
    );

    // Live PG TeamCompliance with incident severity, alert severity, legacy notificationChannel, custom channel & user methods!
    let proj_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let u1_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let rule_inc_id = Uuid::new_v4();
    let rule_alert_id = Uuid::new_v4();
    let rule_method_id = Uuid::new_v4();
    let custom_ch_id = Uuid::new_v4();
    let call_method_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "enableCallNotifications")
           VALUES ($1, 1, 'W4G Proj', $2, true)"#,
    )
    .bind(proj_id)
    .bind(format!("w4g-{}", proj_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug)
           VALUES ($1, 1, 'Bob Responder', $2, $3)"#,
    )
    .bind(u1_id)
    .bind(format!("bob-{}@example.com", u1_id.simple()))
    .bind(format!("bob-{}", u1_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'SRE', $3)"#,
    )
    .bind(team_id)
    .bind(proj_id)
    .bind(format!("sre-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_id)
    .bind(team_id)
    .bind(u1_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (_id, version, "projectId", name, slug, color, "order")
           VALUES ($1, 1, $2, 'SEV1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(proj_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" (_id, version, "projectId", name, slug, color, "order")
           VALUES ($1, 1, $2, 'ALT1', 'alt1', '#ff8800', 1)"#,
    )
    .bind(alert_sev_id)
    .bind(proj_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" (_id, version, name, secret, "isEnabled")
           VALUES ($1, 1, 'PagerBridge', 'sec', true)"#,
    )
    .bind(custom_ch_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserCall" (_id, version, "projectId", "userId", phone, "isVerified", "verificationCode")
           VALUES ($1, 1, $2, $3, '+15550001111', true, '123456')"#,
    )
    .bind(call_method_id)
    .bind(proj_id)
    .bind(u1_id)
    .execute(&pool)
    .await?;
    // Notification rule covering SEV1 via Call + CustomChannel
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule"
           (_id, version, "projectId", "userId", "ruleType", "incidentSeverityId", "userCallId", "customNotificationChannelId")
           VALUES ($1, 1, $2, $3, 'When incident on-call policy is executed', $4, $5, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj_id)
    .bind(u1_id)
    .bind(inc_sev_id)
    .bind(call_method_id)
    .bind(custom_ch_id)
    .execute(&pool)
    .await?;
    // Rule 1: HasIncidentOnCallRules with notificationChannels=["Call","CustomChannel","UnknownFutureChannel"] scoped to SEV1
    sqlx::query(
        r#"INSERT INTO "TeamComplianceSetting"
           (_id, version, "projectId", "teamId", "ruleType", enabled, "notificationChannels")
           VALUES ($1, 1, $2, $3, 'HasIncidentOnCallRules', true, '["Call","CustomChannel","UnknownFutureChannel"]'::jsonb)"#,
    )
    .bind(rule_inc_id)
    .bind(proj_id)
    .bind(team_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamComplianceSettingIncidentSeverity" ("teamComplianceSettingId", "incidentSeverityId")
           VALUES ($1, $2)"#,
    )
    .bind(rule_inc_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;
    // Rule 2: HasAlertOnCallRules with legacy notificationChannel='Call' scoped to ALT1
    sqlx::query(
        r#"INSERT INTO "TeamComplianceSetting"
           (_id, version, "projectId", "teamId", "ruleType", enabled, "notificationChannel")
           VALUES ($1, 1, $2, $3, 'HasAlertOnCallRules', true, 'Call')"#,
    )
    .bind(rule_alert_id)
    .bind(proj_id)
    .bind(team_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamComplianceSettingAlertSeverity" ("teamComplianceSettingId", "alertSeverityId")
           VALUES ($1, $2)"#,
    )
    .bind(rule_alert_id)
    .bind(alert_sev_id)
    .execute(&pool)
    .await?;
    // Rule 3: HasNotificationCallMethod -> Bob passes! (also sets options JSON to cover options parsing)
    sqlx::query(
        r#"INSERT INTO "TeamComplianceSetting"
           (_id, version, "projectId", "teamId", "ruleType", enabled, options)
           VALUES ($1, 1, $2, $3, 'HasNotificationCallMethod', true, '{"severitiesDeleted": false}'::jsonb)"#,
    )
    .bind(rule_method_id)
    .bind(proj_id)
    .bind(team_id)
    .execute(&pool)
    .await?;

    let proj_str = ids.known_project(&proj_id.to_string());
    let member_hdr = ids.member(proj_str, &["ReadTeam", "ReadTeamComplianceSetting"])?;
    let tc = build_pg_team_compliance_router(Arc::clone(&state), ids.auth());
    let (st, comp) = send(
        &tc,
        "GET",
        &format!("/team/compliance-status/{team_id}"),
        &[member_hdr, tenant(proj_str)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(comp["complianceSettings"].as_array().map(Vec::len), Some(3));
    assert_eq!(comp["complianceSettings"][0]["compliantCount"], 1);
    assert_eq!(comp["complianceSettings"][1]["nonCompliantCount"], 1);
    assert_eq!(comp["complianceSettings"][2]["compliantCount"], 1);
    assert_eq!(comp["userComplianceStatuses"][0]["isCompliant"], false);
    assert_eq!(
        comp["userComplianceStatuses"][0]["nonCompliantRules"][0]["ruleType"],
        "HasAlertOnCallRules"
    );

    // Also test evaluate_team_compliance with custom_channels_active = false to cover the else branch.
    let no_custom = store
        .evaluate_team_compliance(team_id, proj_id, false)
        .await?
        .ok_or("expected compliance result")?;
    assert_eq!(
        no_custom.compliance_settings[0].channels_not_checked,
        vec!["CustomChannel"]
    );
    assert!(store
        .evaluate_team_compliance(Uuid::new_v4(), proj_id, true)
        .await?
        .is_none());

    Ok(())
}

/// A name, a website, a link and a message are as long as JavaScript counts them, in whatever
/// alphabet they are written: the limits are of characters, not of bytes. What Node stored is
/// shown on the pages, in the emails and on the settings page, and stays when another line of
/// that page is saved (#17391).
#[tokio::test]
async fn a_limit_is_of_characters_and_not_of_bytes() -> TestResult {
    let letters = |count: usize| "Ж".repeat(count);
    let link = |length: usize| {
        let start = "https://example.com/";
        format!("{start}{}", letters(length - start.len()))
    };
    assert_eq!(validate_product_name(&letters(50)), Ok(()));
    assert!(validate_product_name(&letters(51)).is_err());
    // As in JavaScript, a character beyond the first 65,536 is two.
    assert_eq!(validate_product_name(&"🚀".repeat(25)), Ok(()));
    assert!(validate_product_name(&"🚀".repeat(26)).is_err());
    assert_eq!(validate_website_url(&link(500)), Ok(()));
    assert!(validate_website_url(&link(501)).is_err());
    assert_eq!(validate_help_link(Some(&json!(link(2000)))), Ok(link(2000)));
    assert!(validate_help_link(Some(&json!(link(2001)))).is_err());
    let message = letters(1000);
    assert_eq!(
        validate_invite_message(Some(&json!(message))),
        Ok(message.clone())
    );
    assert!(validate_invite_message(Some(&json!(letters(1001)))).is_err());

    // As Node stored them.
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "brandingProductName" = $1, "helpAndSupport" = $2
           WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
    )
    .bind(letters(50))
    .bind(json!({ "inviteMessage": { "choice": "text", "value": message } }))
    .execute(&pool)
    .await?;
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let store = Arc::new(PgGovernanceStore::new(pool, ch, None));
    store.load_branding().await?;
    let told = store.held_branding().ok_or("nothing is held")?;
    assert_eq!(told.product_branding().product_name, Some(letters(50)));

    let ids = Identities::new();
    let admin = ids.master_admin()?;
    let state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license: make_license_provider(true)?,
        cluster_key: ClusterKeyAuthorization::in_memory(None, "unused"),
        store,
    });
    let names = build_pg_white_label_router(Arc::clone(&state), ids.auth());
    let (status, page) = send(&names, "GET", "/branding/settings", &[admin], None).await?;
    assert_eq!(
        (status, &page["productName"]),
        (StatusCode::OK, &json!(letters(50)))
    );
    for (name, answered) in [
        (letters(51), StatusCode::BAD_REQUEST),
        ("Ы".repeat(50), StatusCode::OK),
    ] {
        let change = Some(json!({ "productName": name }));
        let (status, _) = send(&names, "PUT", "/branding/settings", &[admin], change).await?;
        assert_eq!(status, answered, "{name}");
    }

    let help = build_pg_help_and_support_router(state, ids.auth());
    let path = "/global-config/help-and-support";
    let line = json!({"item": "helpLink", "choice": "link", "value": "https://help.example.com"});
    let (status, saved) = send(&help, "POST", path, &[admin], Some(line)).await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let settings = &saved["settings"];
    assert_eq!(settings["helpLink"]["value"], "https://help.example.com");
    assert_eq!(settings["inviteMessage"]["value"], json!(message));
    Ok(())
}

/// The white label and the help settings are kept in a row that is made when the server is first
/// set up. A save before that says that nothing was saved, and nothing of it shows, and neither
/// does one that the database refuses; the same save is one as soon as the row takes it.
#[tokio::test]
async fn settings_are_only_said_to_be_saved_once_they_are() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let store = Arc::new(PgGovernanceStore::new(pool.clone(), ch, None));
    let ids = Identities::new();
    let admin = ids.master_admin()?;
    let state = Arc::new(PgGovernanceApiState {
        is_billing_enabled: false,
        license: make_license_provider(true)?,
        cluster_key: ClusterKeyAuthorization::in_memory(None, "unused"),
        store: Arc::clone(&store),
    });
    let names = build_pg_white_label_router(Arc::clone(&state), ids.auth());
    let help = build_pg_help_and_support_router(state, ids.auth());
    let name = json!({ "productName": "Acme Status" });
    let link = json!({ "item": "helpLink", "choice": "link", "value": "https://help.example.com" });
    let saves = [
        (&names, "PUT", "/branding/settings", name),
        (&help, "POST", "/global-config/help-and-support", link),
    ];
    let shown = || async {
        let name = store.branding().await;
        let name = name.and_then(|branding| branding.product_branding().product_name);
        (name, store.load_help_and_support().await)
    };

    // What is answered, and what is done to the row then.
    let refusals = [
        (
            StatusCode::BAD_REQUEST,
            "The settings could not be saved because this installation is still being set up. Try again in a minute.",
            r#"INSERT INTO "GlobalConfig" (_id, version)
               VALUES ('00000000-0000-0000-0000-000000000000', 1);
               ALTER TABLE "GlobalConfig" ADD CONSTRAINT "not_now" CHECK (false) NOT VALID"#,
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Database error while processing governance request",
            r#"ALTER TABLE "GlobalConfig" DROP CONSTRAINT "not_now""#,
        ),
    ];
    for (answered, why, then) in refusals {
        for (router, method, path, change) in &saves {
            let change = Some(change.clone());
            let (status, refused) = send(router, method, path, &[admin], change).await?;
            assert_eq!(status, answered, "{path}: {refused}");
            assert_eq!(refused, json!({ "error": why }), "{path}");
        }
        assert_eq!(shown().await, (None, None));
        sqlx::raw_sql(then).execute(&pool).await?;
    }
    for (router, method, path, change) in &saves {
        let (status, saved) = send(router, method, path, &[admin], Some(change.clone())).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {saved}");
    }
    let (product_name, help_and_support) = shown().await;
    assert_eq!(product_name.as_deref(), Some("Acme Status"));
    let help_and_support = help_and_support.ok_or("no help settings are shown")?;
    assert_eq!(
        help_and_support["helpLink"]["value"],
        "https://help.example.com"
    );
    Ok(())
}
