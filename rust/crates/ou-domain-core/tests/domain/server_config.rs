//! A server's core settings, read from its environment as Node's
//! `EnvironmentConfig` reads them (`CoreDomainConfig::for_server`).

use ou_auth::HttpProtocol;
use ou_config::EnvSource;
use ou_domain_core::server_config::{
    cname_record_target_of, cname_target_of_host, parse_int_env_var, sending_warnings,
    SendingEnvironment, SHIPPED_CNAME_RECORD_PLACEHOLDER, UNKNOWN_VERSION,
};
use ou_domain_core::{CoreDomainConfig, ServerSettings};
use serde_json::{json, Value};

/// The server's own settings, its secret made at run time.
fn server() -> ServerSettings {
    ServerSettings {
        encryption_secret: ["core", "settings", "secret"].join("-"),
    }
}

fn env_of(pairs: &[(&str, &str)]) -> EnvSource {
    EnvSource::from_pairs(pairs.iter().copied())
}

/// `HOST`'s name for a CNAME record, as Node's `cnameTargetOfHost` reads
/// it: the cases of Node's own tests, and the ports and colons around them.
#[test]
fn hosts_name_is_read_as_node_reads_it() {
    let hosts = [
        (Some("oneuptime.example.com"), "oneuptime.example.com"),
        (Some("oneuptime.example.com:8080"), "oneuptime.example.com"),
        (Some(" oneuptime.example.com "), "oneuptime.example.com"),
        (Some("OneUptime.Example.com"), "OneUptime.Example.com"),
        (Some("localhost"), ""),
        (Some("LOCALHOST:8080"), ""),
        (Some("127.0.0.1"), ""),
        (Some("203.0.113.5:8080"), ""),
        (Some("[::1]"), ""),
        (Some("[2001:db8::1]:8443"), ""),
        (Some(""), ""),
        (None, ""),
        (Some("1.2.3"), "1.2.3"),
        (Some(":8080"), ""),
        (Some("oneuptime.example.com:"), ""),
        (Some("oneuptime.example.com:123456"), ""),
        (Some("a:b:8080"), ""),
    ];
    for (host, name) in hosts {
        assert_eq!(cname_target_of_host(host), name, "{host:?}");
    }
}

/// A CNAME record setting as Node's `cnameRecordTargetOf` reads it:
/// `HOST`'s name in place of the placeholder the examples ship, when it has
/// a name; any other value, none among them, as it is.
#[test]
fn a_cname_record_setting_is_read_as_node_reads_it() {
    let host = Some("oneuptime.example.com");
    let placeholder = Some(SHIPPED_CNAME_RECORD_PLACEHOLDER);
    assert_eq!(
        cname_record_target_of(placeholder, Some("oneuptime.example.com:8080")),
        "oneuptime.example.com"
    );
    assert_eq!(
        cname_record_target_of(Some(" OneUptime.YourCompany.com "), host),
        "oneuptime.example.com"
    );
    for address in ["localhost", "203.0.113.5", "[2001:db8::1]", ""] {
        assert_eq!(
            cname_record_target_of(placeholder, Some(address)),
            SHIPPED_CNAME_RECORD_PLACEHOLDER
        );
    }
    assert_eq!(
        cname_record_target_of(Some("custom-domains.example.net"), host),
        "custom-domains.example.net"
    );
    assert_eq!(cname_record_target_of(Some(""), host), "");
    assert_eq!(cname_record_target_of(None, host), "");
}

/// With nothing set, a server's core routes run as Node's would.
#[test]
fn a_server_with_nothing_set_runs_with_nodes_defaults() {
    let mut warnings = Vec::new();
    let config = CoreDomainConfig::for_server(server(), &EnvSource::new(), &mut warnings);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(config.encryption_secret, server().encryption_secret);
    assert_eq!(config.previous_encryption_secret, None);
    assert_eq!(
        (config.host.as_str(), config.http_protocol),
        ("", HttpProtocol::Http)
    );
    assert_eq!(
        [
            config.status_page_cname_record,
            config.dashboard_cname_record,
            config.form_cname_record
        ],
        ["", "", ""]
    );
    assert_eq!(config.github_webhook_secret, None);
    assert_eq!(config.ip_whitelist_csv, "");
    assert_eq!(config.server_version, UNKNOWN_VERSION);
    assert!(!config.billing_enabled);
    assert_eq!(config.free_plan_active_monitor_limit, 10);
    assert_eq!(
        (
            config.verification_code_expiry_minutes,
            config.verification_max_attempts,
            config.verification_resend_cooldown_seconds
        ),
        (15, 5, 60)
    );
}

/// Each setting a server sets is read as Node reads it.
#[test]
fn a_servers_settings_are_read_as_node_reads_them() {
    let webhook = ["webhook", "settings", "value"].join("-");
    let env = env_of(&[
        ("HOST", "oneuptime.example.com:8080"),
        ("HTTP_PROTOCOL", "https"),
        ("STATUS_PAGE_CNAME_RECORD", SHIPPED_CNAME_RECORD_PLACEHOLDER),
        ("DASHBOARD_CNAME_RECORD", "dashboards.example.net"),
        ("APP_VERSION", "18.9.1"),
        ("IP_WHITELIST", "203.0.113.7,198.51.100.0/24"),
        ("GITHUB_APP_WEBHOOK_SECRET", &webhook),
        ("BILLING_ENABLED", "true"),
        ("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", " 0 "),
        ("NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES", "30"),
        ("NOTIFICATION_VERIFICATION_MAX_ATTEMPTS", "3"),
        ("NOTIFICATION_VERIFICATION_RESEND_COOLDOWN_SECONDS", "120"),
    ]);
    let mut warnings = Vec::new();
    let config = CoreDomainConfig::for_server(server(), &env, &mut warnings);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        (config.host.as_str(), config.http_protocol),
        ("oneuptime.example.com:8080", HttpProtocol::Https)
    );
    // Forms point at the status pages' record while they have none of their own.
    assert_eq!(
        [
            config.status_page_cname_record,
            config.dashboard_cname_record,
            config.form_cname_record
        ],
        [
            "oneuptime.example.com",
            "dashboards.example.net",
            "oneuptime.example.com"
        ]
    );
    assert_eq!(config.github_webhook_secret, Some(webhook));
    assert_eq!(config.ip_whitelist_csv, "203.0.113.7,198.51.100.0/24");
    assert_eq!(config.server_version, "18.9.1");
    assert!(config.billing_enabled);
    assert_eq!(config.free_plan_active_monitor_limit, 0);
    assert_eq!(
        (
            config.verification_code_expiry_minutes,
            config.verification_max_attempts,
            config.verification_resend_cooldown_seconds
        ),
        (30, 3, 120)
    );

    // Forms' own record is used as it is: Node puts HOST's name in place of
    // the placeholder in the other two only.
    for form in ["forms.example.net", SHIPPED_CNAME_RECORD_PLACEHOLDER] {
        let env = env_of(&[
            ("HOST", "oneuptime.example.com"),
            ("FORM_CNAME_RECORD", form),
        ]);
        let config = CoreDomainConfig::for_server(server(), &env, &mut warnings);
        assert_eq!(config.form_cname_record, form);
    }
    assert!(warnings.is_empty(), "{warnings:?}");
}

/// A value Node would not take is not taken: the default is, with Node's
/// warning in Node's words.
#[test]
fn a_bad_value_is_warned_of_in_nodes_words_and_not_used() {
    let env = env_of(&[
        ("HTTP_PROTOCOL", "HTTPS"),
        ("BILLING_ENABLED", "TRUE"),
        ("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", "ten"),
        ("NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES", "15m"),
        ("NOTIFICATION_VERIFICATION_MAX_ATTEMPTS", "0"),
        (
            "NOTIFICATION_VERIFICATION_RESEND_COOLDOWN_SECONDS",
            "9007199254740992",
        ),
        ("APP_VERSION", ""),
        ("GITHUB_APP_WEBHOOK_SECRET", ""),
    ]);
    let mut warnings = Vec::new();
    let config = CoreDomainConfig::for_server(server(), &env, &mut warnings);
    assert_eq!(config.http_protocol, HttpProtocol::Http);
    assert!(!config.billing_enabled);
    assert_eq!(config.free_plan_active_monitor_limit, 10);
    assert_eq!(
        (
            config.verification_code_expiry_minutes,
            config.verification_max_attempts,
            config.verification_resend_cooldown_seconds
        ),
        (15, 5, 60)
    );
    assert_eq!(config.server_version, UNKNOWN_VERSION);
    assert_eq!(config.github_webhook_secret, None);
    let said: Vec<(&str, &str)> = warnings
        .iter()
        .map(|warning| (warning.key.as_str(), warning.message.as_str()))
        .collect();
    assert_eq!(
        said,
        [
            (
                "NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES",
                "Invalid environment variable NOTIFICATION_VERIFICATION_CODE_EXPIRY_MINUTES=\"15m\" (expected an integer >= 1). Falling back to default 15."
            ),
            (
                "NOTIFICATION_VERIFICATION_MAX_ATTEMPTS",
                "Invalid environment variable NOTIFICATION_VERIFICATION_MAX_ATTEMPTS=\"0\" (must be at least 1). Falling back to default 5."
            ),
            (
                "NOTIFICATION_VERIFICATION_RESEND_COOLDOWN_SECONDS",
                "Invalid environment variable NOTIFICATION_VERIFICATION_RESEND_COOLDOWN_SECONDS=\"9007199254740992\" (integer is out of safe range). Falling back to default 60."
            ),
            (
                "ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN",
                "Invalid environment variable ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN=\"ten\" (expected an integer >= 0). Falling back to default 10."
            ),
            (
                "BILLING_ENABLED",
                "Invalid environment variable BILLING_ENABLED=\"TRUE\" (expected true or false, exactly as written). Falling back to default false. Set BILLING_ENABLED=true or BILLING_ENABLED=false."
            ),
            (
                "HTTP_PROTOCOL",
                "Invalid environment variable HTTP_PROTOCOL=\"HTTPS\" (expected http or https, exactly as written). Falling back to default http."
            ),
        ]
    );
}

/// Node's `parseIntEnvVar`: plain digits, with an optional `-` and spaces
/// around them, for a safe integer from the least it may be.
#[test]
fn a_whole_number_is_read_as_node_reads_one() {
    let read = |raw: &str, min: u64| {
        let mut warnings = Vec::new();
        let value = parse_int_env_var(&env_of(&[("N", raw)]), "N", 7, min, &mut warnings);
        let said: Vec<String> = warnings
            .into_iter()
            .map(|warning| warning.message)
            .collect();
        (value, said)
    };
    let fallback = |raw: &str, reason: &str| {
        (
            7,
            vec![format!(
                "Invalid environment variable N=\"{raw}\" ({reason}). Falling back to default 7."
            )],
        )
    };
    assert_eq!(read("  ", 1), (7, vec![]));
    assert_eq!(read(" 12 ", 1), (12, vec![]));
    assert_eq!(read("0012", 1), (12, vec![]));
    assert_eq!(read("0", 0), (0, vec![]));
    assert_eq!(read("-0", 0), (0, vec![]));
    assert_eq!(read("9007199254740991", 0), (9_007_199_254_740_991, vec![]));
    assert_eq!(read("0", 1), fallback("0", "must be at least 1"));
    assert_eq!(read("-3", 0), fallback("-3", "must be at least 0"));
    assert_eq!(read("4", 5), fallback("4", "must be at least 5"));
    assert_eq!(read("1e3", 1), fallback("1e3", "expected an integer >= 1"));
    assert_eq!(read("-", 2), fallback("-", "expected an integer >= 2"));
    assert_eq!(read("+5", 1), fallback("+5", "expected an integer >= 1"));
    for raw in [
        "9007199254740992",
        "-9007199254740992",
        "-99999999999999999999",
    ] {
        assert_eq!(read(raw, 1), fallback(raw, "integer is out of safe range"));
    }
    assert_eq!(
        parse_int_env_var(&EnvSource::new(), "N", 7, 1, &mut Vec::new()),
        7
    );
}

/// The secret before a rotation is the one `ENCRYPTION_SECRET_PREVIOUS`
/// names while it is set and is another secret than the server's, as Node's
/// `PreviousEncryptionSecret.get` reads it.
#[test]
fn the_secret_before_a_rotation_is_read_as_node_reads_it() {
    let before = ["core", "secret", "before"].join("-");
    let now = server().encryption_secret;
    for (set, read) in [
        (before.as_str(), Some(before.as_str())),
        (" ", Some(" ")),
        ("", None),
        (now.as_str(), None),
    ] {
        let env = env_of(&[("ENCRYPTION_SECRET_PREVIOUS", set)]);
        let mut warnings = Vec::new();
        let config = CoreDomainConfig::for_server(server(), &env, &mut warnings);
        assert_eq!(
            config.previous_encryption_secret.as_deref(),
            read,
            "{set:?}"
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }
}

/// A server's settings print no secret.
#[test]
fn a_servers_settings_print_no_secret() {
    let settings = server();
    let printed = format!("{settings:?}");
    assert_eq!(printed, "ServerSettings { .. }");
    let before = ["core", "secret", "before"].join("-");
    let env = env_of(&[("ENCRYPTION_SECRET_PREVIOUS", before.as_str())]);
    let config = CoreDomainConfig::for_server(settings, &env, &mut Vec::new());
    let printed = format!("{config:?}");
    assert!(!printed.contains(&server().encryption_secret), "{printed}");
    assert!(!printed.contains(&before), "{printed}");
    assert!(
        printed.contains("previous_encryption_secret: Some(\"<redacted>\")"),
        "{printed}"
    );
    assert!(
        printed.contains("free_plan_active_monitor_limit: 10"),
        "{printed}"
    );
}

/// The update status says whether the update check is off and which release
/// channel the server follows, as Node reads `DISABLE_UPDATE_CHECK` (`true`
/// or `false`, any case) and `UPDATE_CHANNEL`.
#[test]
fn a_server_reads_whether_it_checks_for_updates_and_on_which_channel() {
    use ou_workers::update_check::ReleaseChannel;
    let mut warnings = Vec::new();
    let config = CoreDomainConfig::for_server(server(), &env_of(&[]), &mut warnings);
    assert!(!config.update_check_disabled);
    assert_eq!(config.update_channel, ReleaseChannel::Release);
    let env = env_of(&[
        ("DISABLE_UPDATE_CHECK", " True "),
        ("UPDATE_CHANNEL", "enterprise-stable"),
    ]);
    let config = CoreDomainConfig::for_server(server(), &env, &mut warnings);
    assert!(config.update_check_disabled);
    assert_eq!(config.update_channel, ReleaseChannel::Stable);
    assert!(warnings.is_empty(), "{warnings:?}");
}

/// What is wrong with the call voice's settings, as the setup checklist
/// says it beside SMS and calls (Node's `readCallVoice` and
/// `readLetProjectsChooseCallVoice`, #11064, #11462): a voice OneUptime does
/// not offer, and a switch that is neither true nor false, or set on a
/// server that bills its projects for calls. A voice it offers, and true or
/// false in any case, say nothing.
#[test]
fn the_call_voices_settings_say_what_is_wrong_with_them() {
    let mut warnings = Vec::new();
    let problems = |pairs: &[(&str, &str)]| {
        CoreDomainConfig::for_server(server(), &env_of(pairs), &mut Vec::new()).call_voice_problems
    };
    assert!(problems(&[]).is_empty());
    assert!(problems(&[
        ("GLOBAL_TWILIO_CALL_VOICE", " Polly.Joanna-Neural "),
        ("GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE", " TRUE "),
    ])
    .is_empty());
    assert_eq!(
        problems(&[
            ("GLOBAL_TWILIO_CALL_VOICE", "Polly.Joanna"),
            ("GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE", "yes"),
        ]),
        [
            "GLOBAL_TWILIO_CALL_VOICE: \"Polly.Joanna\" is not a voice OneUptime offers, so calls speak with your Twilio account's default voice. Set it to one of Polly.Joanna-Neural, Polly.Matthew-Neural, Polly.Amy-Neural, Polly.Brian-Neural, Google.en-US-Neural2-F, Google.en-US-Neural2-J, or leave it empty to choose the voice in the Admin Dashboard.",
            "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE: \"yes\" is neither true nor false, so projects speak with the server's voice until it is fixed. Set it to true or false, or leave it empty to set Let projects choose their call voice in the Admin Dashboard.",
        ]
    );
    let billed = CoreDomainConfig::for_server(
        server(),
        &env_of(&[
            ("BILLING_ENABLED", "true"),
            ("GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE", "true"),
        ]),
        &mut warnings,
    );
    assert_eq!(
        billed.call_voice_problems,
        ["GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE is set, but this server bills its projects for calls, as OneUptime Cloud does: projects never choose the voice of their calls through its Twilio account, so the variable is ignored. Remove it."]
    );
}

/// What the Admin Dashboard is told of the variables the server sends with, for each environment
/// of the fixture. `SendingEnvironmentAnswers.test.ts` holds the page to the same answers. A
/// password, a key or a token, all of which start with "the-" there, is in none of them.
#[test]
fn what_the_environment_sends_with_is_told_without_its_secrets(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture: Value =
        serde_json::from_str(include_str!("../fixtures/sending_environment.json"))?;
    for channel in ["email", "twilio"] {
        for case in fixture[channel].as_array().ok_or("no cases")? {
            let environment = case["environment"].as_object().ok_or("no environment")?;
            let pairs = environment
                .iter()
                .filter_map(|(name, value)| Some((name.as_str(), value.as_str()?)));
            let is_billing_enabled = case["isBillingEnabled"] == json!(true);
            let told =
                SendingEnvironment::from_env(&EnvSource::from_pairs(pairs), is_billing_enabled);
            let answer = match channel {
                "email" => told.email,
                _ => told.twilio,
            };
            assert_eq!(answer, case["answer"], "{channel}: {}", case["name"]);
            assert!(!answer.to_string().contains("the-"), "{answer}");
        }
    }
    Ok(())
}

/// Of each of these environments the app's log says what the Admin Dashboard says is wrong, each
/// thing once, and of one that nothing is wrong with nothing.
#[test]
fn the_log_says_what_the_admin_dashboard_says_is_wrong_with_the_environment(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture: Value =
        serde_json::from_str(include_str!("../fixtures/sending_environment.json"))?;
    let mut faulty = 0;
    for channel in ["email", "twilio"] {
        for case in fixture[channel].as_array().ok_or("no cases")? {
            let environment = case["environment"].as_object().ok_or("no environment")?;
            let pairs = environment
                .iter()
                .filter_map(|(name, value)| Some((name.as_str(), value.as_str()?)));
            let is_billing_enabled = case["isBillingEnabled"] == json!(true);
            let log: Vec<String> =
                sending_warnings(&EnvSource::from_pairs(pairs), is_billing_enabled)
                    .into_iter()
                    .map(|warning| warning.message)
                    .collect();
            let log = log.join("\n");
            let answer = &case["answer"];
            let lists = [&answer["problems"], &answer["ignored"]];
            let single = [
                &answer["callVoiceProblem"],
                &answer["letProjectsChooseCallVoiceProblem"],
                &answer["smsProvider"]["problem"],
                &answer["callProvider"]["problem"],
            ];
            let shown: Vec<&str> = lists
                .into_iter()
                .filter_map(Value::as_array)
                .flatten()
                .chain(single)
                .filter_map(Value::as_str)
                .collect();
            for sentence in &shown {
                assert_eq!(log.matches(sentence).count(), 1, "{sentence}: {log}");
            }
            assert_eq!(log.is_empty(), shown.is_empty(), "{log}");
            assert!(!log.contains("the-"), "a secret is not said: {log}");
            faulty += usize::from(!shown.is_empty());
        }
    }
    assert!(faulty >= 8, "the fixture has environments with a fault");
    Ok(())
}

/// Each rule by itself, and which variable the log names it beside.
#[test]
fn the_log_names_the_variable_that_something_is_wrong_with() {
    const RESEND: [(&str, &str); 4] = [
        ("GLOBAL_EMAIL_SERVER_TYPE", "resend"),
        ("GLOBAL_EMAIL_RESEND_API_KEY", "a-key"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "alerts@example.com"),
        ("GLOBAL_EMAIL_FROM_NAME", "Alerts"),
    ];
    const TWILIO: [(&str, &str); 3] = [
        ("GLOBAL_TWILIO_ACCOUNT_SID", "AC1"),
        ("GLOBAL_TWILIO_AUTH_TOKEN", "a-token"),
        ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+14155550100"),
    ];
    let said = |pairs: &[(&str, &str)], is_billing_enabled: bool| -> Vec<(String, String)> {
        sending_warnings(&env_of(pairs), is_billing_enabled)
            .into_iter()
            .map(|warning| (warning.key, warning.message))
            .collect()
    };
    let choose = "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE";
    for usable in [
        Vec::new(),
        RESEND.to_vec(),
        TWILIO.to_vec(),
        vec![("GLOBAL_SMS_PROVIDER", "Twilio"), (choose, "true")],
        [&RESEND[..], &TWILIO[..], &[(choose, "false")]].concat(),
    ] {
        assert!(said(&usable, false).is_empty(), "{usable:?}");
    }

    let mail = "GLOBAL_EMAIL_SERVER_TYPE";
    let account = "GLOBAL_TWILIO_ACCOUNT_SID";
    let resend_and = |more: &[(&'static str, &'static str)]| [&RESEND[..], more].concat();
    for (pairs, is_billing_enabled, expected) in [
        (
            vec![("GLOBAL_EMAIL_SMTP_HOST", "mail.example.com")],
            false,
            vec![(mail, "GLOBAL_EMAIL_SMTP_HOST is set, but GLOBAL_EMAIL_SERVER_TYPE is not, so nothing reads it: the email settings saved in the Admin Dashboard are used. Set GLOBAL_EMAIL_SERVER_TYPE too, or remove it.")],
        ),
        (
            resend_and(&[("GLOBAL_EMAIL_SMTP_HOST", "mail.example.com")]),
            false,
            vec![(mail, "GLOBAL_EMAIL_SMTP_HOST is set, but the email settings the GLOBAL_EMAIL_ variables describe do not read it, so it changes nothing. Remove it, or check GLOBAL_EMAIL_SERVER_TYPE and the variables that pick how email is sent.")],
        ),
        (
            [
                &RESEND[..1],
                &RESEND[2..],
                &[
                    ("GLOBAL_EMAIL_SMTP_HOST", "mail.example.com"),
                    ("GLOBAL_EMAIL_SMTP_PORT", "587"),
                ],
            ]
            .concat(),
            false,
            vec![
                (mail, "The email settings set by environment variables cannot send: GLOBAL_EMAIL_RESEND_API_KEY is not set: Resend sends nothing without it."),
                (mail, "GLOBAL_EMAIL_SMTP_HOST and GLOBAL_EMAIL_SMTP_PORT are set, but the email settings the GLOBAL_EMAIL_ variables describe do not read them, so they change nothing. Remove them, or check GLOBAL_EMAIL_SERVER_TYPE and the variables that pick how email is sent."),
            ],
        ),
        (
            TWILIO[..1].to_vec(),
            false,
            vec![(account, "The Twilio account set by environment variables cannot send: GLOBAL_TWILIO_AUTH_TOKEN is not set: Twilio refuses the account without its auth token. GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER is not set: calls go out from it.")],
        ),
        (
            TWILIO[1..2].to_vec(),
            false,
            vec![(account, "GLOBAL_TWILIO_AUTH_TOKEN is set, but GLOBAL_TWILIO_ACCOUNT_SID is not, so nothing reads it: the Twilio account saved in the Admin Dashboard is used. Set GLOBAL_TWILIO_ACCOUNT_SID too, or remove it.")],
        ),
        (
            vec![("GLOBAL_SMS_PROVIDER", "Pigeon"), ("GLOBAL_CALL_PROVIDER", "SMPP")],
            false,
            vec![
                ("GLOBAL_SMS_PROVIDER", "GLOBAL_SMS_PROVIDER is set to an unknown provider \"Pigeon\"."),
                ("GLOBAL_CALL_PROVIDER", "GLOBAL_CALL_PROVIDER is set to SMPP, which does not support Call."),
            ],
        ),
        (
            vec![(choose, "yes")],
            false,
            vec![(choose, "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE: \"yes\" is neither true nor false, so projects speak with the server's voice until it is fixed. Set it to true or false, or leave it empty to set Let projects choose their call voice in the Admin Dashboard.")],
        ),
        (
            vec![(choose, "true")],
            true,
            vec![(choose, "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE is set, but this server bills its projects for calls, as OneUptime Cloud does: projects never choose the voice of their calls through its Twilio account, so the variable is ignored. Remove it.")],
        ),
    ] {
        let expected: Vec<(String, String)> = expected
            .into_iter()
            .map(|(variable, sentence)| (variable.to_owned(), sentence.to_owned()))
            .collect();
        assert_eq!(said(&pairs, is_billing_enabled), expected);
    }
    let voice = said(&[("GLOBAL_TWILIO_CALL_VOICE", "Polly.Joanna")], false);
    assert_eq!(voice.len(), 1, "{voice:?}");
    assert_eq!(voice[0].0, "GLOBAL_TWILIO_CALL_VOICE");
}

/// Which of the VAPID keys the environment sets (Node's
/// `VapidKeys.readEnvironment`): both, neither, or one without the other,
/// whitespace aside.
#[test]
fn the_browser_push_keys_are_both_neither_or_one() {
    use ou_domain_core::state::BrowserPushKeys;
    let keys = |pairs: &[(&str, &str)]| {
        CoreDomainConfig::for_server(server(), &env_of(pairs), &mut Vec::new()).browser_push_keys
    };
    assert_eq!(keys(&[]), BrowserPushKeys::Neither);
    assert_eq!(
        keys(&[("VAPID_PUBLIC_KEY", " "), ("VAPID_PRIVATE_KEY", "")]),
        BrowserPushKeys::Neither
    );
    assert_eq!(
        keys(&[("VAPID_PUBLIC_KEY", "BPublic")]),
        BrowserPushKeys::One
    );
    assert_eq!(
        keys(&[
            ("VAPID_PUBLIC_KEY", "BPublic"),
            ("VAPID_PRIVATE_KEY", "private")
        ]),
        BrowserPushKeys::Both
    );
}
