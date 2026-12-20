//! What the server says once at its start of the secrets an installation may
//! still hold at a value the OneUptime repository ships, which is public: Node's
//! `EncryptionSecretWarning` (said by `StartServer.init`) and the
//! `ClusterKeyWarning`, `RegisterProbeKeyWarning`, `DatastorePasswordWarning`
//! and `InboundEmailWebhookSecretWarning` `App/Index.ts` said, in their words.
//! Nothing refuses to start over them, so the log says what each leaves open,
//! and what to set.

use ou_config::setup::usable_inbound_email_webhook_secret;
use ou_config::{is_shipped_secret_value, js, ConfigWarning, EnvSource};

/// Where the Docker Compose guide shows how to change PostgreSQL's password
/// (Node's `ChangeDatabasePasswordDocsUrl`).
pub(crate) const CHANGE_DATABASE_PASSWORD_DOCS_URL: &str =
    "https://oneuptime.com/docs/installation/docker-compose#change-the-database-password";

/// Node's `EncryptionSecretWarning`.
pub(crate) const ENCRYPTION_SECRET_WARNING: &str = "ENCRYPTION_SECRET is unset or still one of the placeholder values shipped in this repository (\"secret\", or the \"please-change-this-to-random-value\" that config.example.env sets). Every encrypted database column (integration tokens, SMTP credentials, on-call calendar feed tokens) is protected only by a key that is public in the OneUptime repository. Set ENCRYPTION_SECRET to a long random value in config.env (or the Helm chart) before storing anything sensitive. Once anything is stored, rotate it with npm run rotate-encryption-secret (Docker Compose) or the rotation Job (Kubernetes): changing the value alone makes values encrypted with the old key unreadable. Sign-in and other tokens are not signed with it: until it is set, OneUptime signs them with a random key it generated for this installation and keeps in the database.";

/// Node's `ClusterKeyWarning`.
pub(crate) const CLUSTER_KEY_WARNING: &str = "ONEUPTIME_SECRET is unset or still a value shipped in the OneUptime repository (\"secret\", or a \"please-change-this-to-random-value\" placeholder from config.example.env). OneUptime refuses that value from any caller. Its own services call each other with a key this installation derives for itself instead, so nothing needs changing for them. Anything else that calls OneUptime with ONEUPTIME_SECRET needs a long random value: npm start and npm run update put one in config.env for Docker Compose; with Helm, set oneuptimeSecret to one.";

/// Node's `RegisterProbeKeyWarning`.
pub(crate) const REGISTER_PROBE_KEY_WARNING: &str = "REGISTER_PROBE_KEY is unset or still a value shipped in the OneUptime repository (\"secret\", or a \"please-change-this-to-random-value\" placeholder from config.example.env). OneUptime refuses that value, so no probe can register as a global probe until REGISTER_PROBE_KEY is a long random value, the same on the app and on every global probe. npm start and npm run update put one in config.env for Docker Compose; with Helm, leave registerProbeKey empty to have the chart generate one, or set it to one.";

/// Node's `InboundEmailWebhookSecretWarning`, with its
/// `InboundEmailSetupDocsUrl`: names the setting and what to set it to, never
/// a value.
pub(crate) const INBOUND_EMAIL_WEBHOOK_SECRET_WARNING: &str = "INBOUND_EMAIL_DOMAIN is set, but INBOUND_EMAIL_WEBHOOK_SECRET is unset, blank or a placeholder from the OneUptime repository or its docs, so nothing proves an email was delivered by SendGrid. OneUptime refuses every email delivered to the inbound domain until it is set (with 503, which SendGrid retries for up to three days), and none reaches an Incoming Email monitor or a workflow. If the Destination URL in SendGrid's Inbound Parse settings already ends with a long random value of your own, set INBOUND_EMAIL_WEBHOOK_SECRET to that value. Otherwise change that URL first, to end with a new long random value (https://<your OneUptime host>/incoming-email/sendgrid/<the new value>), and then set INBOUND_EMAIL_WEBHOOK_SECRET to the same value, so that SendGrid retries the emails sent in between instead of having them refused for a wrong secret. With Docker Compose, set it in config.env and run npm start; with Helm, set inboundEmail.webhookSecret and upgrade the release. See https://oneuptime.com/docs/self-hosted/sendgrid-inbound-email#configure-oneuptime.";

/// Whether incoming email is on (INBOUND_EMAIL_DOMAIN) with no webhook secret
/// the server may use (Node's `InboundEmailWebhookSecretWarning` condition):
/// unset, blank, a value the repository ships or a placeholder the guide
/// prints. Every delivery is then refused, and the provider tells no one. A
/// blank domain is none, as the webhook and OneUptime Health take it.
fn is_inbound_email_webhook_secret_missing(env: &EnvSource) -> bool {
    env.get_non_empty("INBOUND_EMAIL_DOMAIN").is_some()
        && usable_inbound_email_webhook_secret(env.get("INBOUND_EMAIL_WEBHOOK_SECRET")).is_none()
}

/// Whether ENCRYPTION_SECRET is unset or a value the repository ships, by its
/// own, older rule (Node's `IsEncryptionSecretInsecure`): blank, "secret", or
/// starting with the "please-change-this" of config.example.env's
/// placeholders, compared case-sensitively.
fn is_encryption_secret_insecure(env: &EnvSource) -> bool {
    env.get("ENCRYPTION_SECRET").is_none_or(|raw| {
        let value = js::trim(raw);
        value.is_empty() || value == "secret" || value.starts_with("please-change-this")
    })
}

/// The datastore passwords that hold a value the repository ships (Node's
/// `ShippedDatastorePasswordSettings`): a blank one is an operator's own
/// choice (a cache without a password), so only one that is not blank
/// counts. Valkey's is VALKEY_PASSWORD, or the REDIS_PASSWORD it was called
/// before, and is named VALKEY_PASSWORD either way.
fn shipped_datastore_passwords(env: &EnvSource) -> Vec<&'static str> {
    let non_empty = |key: &str| env.get(key).filter(|value| !value.is_empty());
    [
        ("DATABASE_PASSWORD", non_empty("DATABASE_PASSWORD")),
        ("CLICKHOUSE_PASSWORD", non_empty("CLICKHOUSE_PASSWORD")),
        (
            "VALKEY_PASSWORD",
            non_empty("VALKEY_PASSWORD").or_else(|| non_empty("REDIS_PASSWORD")),
        ),
    ]
    .into_iter()
    .filter(|(_, value)| {
        value.is_some_and(|value| {
            !js::trim(value).is_empty() && is_shipped_secret_value(Some(value))
        })
    })
    .map(|(setting, _)| setting)
    .collect()
}

/// What the server says of `settings`, datastore passwords that still hold a
/// shipped value (Node's `describeShippedDatastorePasswords`).
fn describe_shipped_datastore_passwords(settings: &[&str]) -> Option<String> {
    let (last, rest) = settings.split_last()?;
    let named = if rest.is_empty() {
        (*last).to_string()
    } else {
        format!("{} and {last}", rest.join(", "))
    };
    let verb = if rest.is_empty() { "holds" } else { "hold" };
    Some(format!(
        "{named} still {verb} a value shipped in the OneUptime repository (\"secret\", or a \"please-change-this-to-random-value\" placeholder from config.example.env), which is public. With Docker Compose, npm start and npm run update give the bundled ClickHouse and Valkey a random password, and {CHANGE_DATABASE_PASSWORD_DOCS_URL} shows how to change PostgreSQL's. A datastore OneUptime does not run needs a long random password of its own, set here and on the datastore."
    ))
}

/// What the server says once at its start of the secrets in `env` that still
/// hold a value the repository ships, in the order Node's app said them.
pub(crate) fn shipped_secret_warnings(env: &EnvSource) -> Vec<ConfigWarning> {
    let warning = |key: &str, message: &str| ConfigWarning {
        key: key.to_string(),
        message: message.to_string(),
    };
    let mut warnings = Vec::new();
    if is_encryption_secret_insecure(env) {
        warnings.push(warning("ENCRYPTION_SECRET", ENCRYPTION_SECRET_WARNING));
    }
    if is_shipped_secret_value(env.get("ONEUPTIME_SECRET")) {
        warnings.push(warning("ONEUPTIME_SECRET", CLUSTER_KEY_WARNING));
    }
    if is_shipped_secret_value(env.get("REGISTER_PROBE_KEY")) {
        warnings.push(warning("REGISTER_PROBE_KEY", REGISTER_PROBE_KEY_WARNING));
    }
    let passwords = shipped_datastore_passwords(env);
    if let Some(message) = describe_shipped_datastore_passwords(&passwords) {
        warnings.push(warning(&passwords.join(","), &message));
    }
    if is_inbound_email_webhook_secret_missing(env) {
        warnings.push(warning(
            "INBOUND_EMAIL_WEBHOOK_SECRET",
            INBOUND_EMAIL_WEBHOOK_SECRET_WARNING,
        ));
    }
    warnings
}

/// Says [`shipped_secret_warnings`] in the log, each once, as warnings.
pub(crate) fn log_shipped_secret_warnings(env: &EnvSource) {
    for warning in shipped_secret_warnings(env) {
        tracing::warn!(key = warning.key.as_str(), "{}", warning.message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(env: &[(&str, &str)]) -> Vec<String> {
        shipped_secret_warnings(&EnvSource::from_pairs(env.iter().copied()))
            .into_iter()
            .map(|warning| warning.key)
            .collect()
    }

    const OWN: [(&str, &str); 6] = [
        ("ENCRYPTION_SECRET", "an-encryption-secret-of-our-own"),
        ("ONEUPTIME_SECRET", "a-cluster-key-of-our-own"),
        ("REGISTER_PROBE_KEY", "a-probe-key-of-our-own"),
        ("DATABASE_PASSWORD", "a-database-password-of-our-own"),
        ("CLICKHOUSE_PASSWORD", "a-clickhouse-password-of-our-own"),
        ("VALKEY_PASSWORD", "a-valkey-password-of-our-own"),
    ];

    fn with(changes: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
        let mut env: Vec<_> = OWN
            .iter()
            .filter(|(key, _)| !changes.iter().any(|(changed, _)| changed == key))
            .copied()
            .collect();
        env.extend(changes.iter().copied());
        env
    }

    #[test]
    fn an_installation_with_secrets_of_its_own_is_told_nothing() {
        assert!(keys(&OWN).is_empty());
    }

    #[test]
    fn each_secret_still_at_a_shipped_value_is_said_once_in_the_node_releases_words() {
        // As config.example.env ships them, and the code's old fallback.
        let shipped = [
            ("ENCRYPTION_SECRET", "please-change-this-to-random-value"),
            ("ONEUPTIME_SECRET", "secret"),
            (
                "REGISTER_PROBE_KEY",
                "probe-1-please-change-this-to-random-value",
            ),
            ("DATABASE_PASSWORD", "please-change-this-to-random-value"),
            ("CLICKHOUSE_PASSWORD", " secret "),
            ("REDIS_PASSWORD", "please-change-this-to-random-value"),
        ];
        let env = EnvSource::from_pairs(shipped);
        let warnings = shipped_secret_warnings(&env);
        let said: Vec<(&str, &str)> = warnings
            .iter()
            .map(|warning| (warning.key.as_str(), warning.message.as_str()))
            .collect();
        assert_eq!(
            said[..3],
            [
                ("ENCRYPTION_SECRET", ENCRYPTION_SECRET_WARNING),
                ("ONEUPTIME_SECRET", CLUSTER_KEY_WARNING),
                ("REGISTER_PROBE_KEY", REGISTER_PROBE_KEY_WARNING),
            ]
        );
        assert_eq!(said.len(), 4);
        assert_eq!(
            said[3].0,
            "DATABASE_PASSWORD,CLICKHOUSE_PASSWORD,VALKEY_PASSWORD"
        );
        assert_eq!(
            said[3].1,
            "DATABASE_PASSWORD, CLICKHOUSE_PASSWORD and VALKEY_PASSWORD still hold a value shipped in the OneUptime repository (\"secret\", or a \"please-change-this-to-random-value\" placeholder from config.example.env), which is public. With Docker Compose, npm start and npm run update give the bundled ClickHouse and Valkey a random password, and https://oneuptime.com/docs/installation/docker-compose#change-the-database-password shows how to change PostgreSQL's. A datastore OneUptime does not run needs a long random password of its own, set here and on the datastore."
        );
    }

    #[test]
    fn unset_secrets_are_said_and_blank_passwords_are_an_operators_own_choice() {
        assert_eq!(
            keys(&[]),
            [
                "ENCRYPTION_SECRET",
                "ONEUPTIME_SECRET",
                "REGISTER_PROBE_KEY"
            ]
        );
        assert_eq!(
            keys(&with(&[
                ("VALKEY_PASSWORD", ""),
                ("CLICKHOUSE_PASSWORD", "  ")
            ])),
            Vec::<String>::new()
        );
        // One password alone holds; VALKEY_PASSWORD wins over REDIS_PASSWORD.
        let env = EnvSource::from_pairs(with(&[("DATABASE_PASSWORD", "secret")]));
        let warnings = shipped_secret_warnings(&env);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0]
            .message
            .starts_with("DATABASE_PASSWORD still holds a value shipped"));
        assert!(keys(&with(&[("REDIS_PASSWORD", "secret")])).is_empty());
        assert_eq!(
            keys(&with(&[
                ("VALKEY_PASSWORD", ""),
                ("REDIS_PASSWORD", "secret")
            ])),
            ["VALKEY_PASSWORD"]
        );
    }

    #[test]
    fn incoming_email_without_a_secret_of_its_own_is_said_once_in_the_node_releases_words() {
        // Unset, blank, shipped, or a placeholder the guide prints, whatever its case.
        for secret in [
            None,
            Some(" "),
            Some("secret"),
            Some("please-change-this-to-random-value"),
            Some("your_secret"),
            Some(" Your-Secret "),
            Some("REPLACE-WITH-A-STRONG-RANDOM-SECRET"),
        ] {
            let mut env = with(&[("INBOUND_EMAIL_DOMAIN", "inbound.example.com")]);
            if let Some(secret) = secret {
                env.push(("INBOUND_EMAIL_WEBHOOK_SECRET", secret));
            }
            let warnings = shipped_secret_warnings(&EnvSource::from_pairs(env));
            let said: Vec<(&str, &str)> = warnings
                .iter()
                .map(|warning| (warning.key.as_str(), warning.message.as_str()))
                .collect();
            assert_eq!(
                said,
                [(
                    "INBOUND_EMAIL_WEBHOOK_SECRET",
                    INBOUND_EMAIL_WEBHOOK_SECRET_WARNING
                )],
                "{secret:?}"
            );
        }
        assert!(INBOUND_EMAIL_WEBHOOK_SECRET_WARNING.starts_with(
            "INBOUND_EMAIL_DOMAIN is set, but INBOUND_EMAIL_WEBHOOK_SECRET is unset, blank or a placeholder from the OneUptime repository or its docs"
        ));
        assert!(INBOUND_EMAIL_WEBHOOK_SECRET_WARNING.ends_with(
            "See https://oneuptime.com/docs/self-hosted/sendgrid-inbound-email#configure-oneuptime."
        ));
    }

    #[test]
    fn incoming_email_is_said_last_and_only_while_it_is_on_without_a_secret() {
        // Said after the other secrets, as App/Index.ts said them.
        let env = EnvSource::from_pairs([
            ("INBOUND_EMAIL_DOMAIN", "inbound.example.com"),
            ("INBOUND_EMAIL_WEBHOOK_SECRET", "your-secret"),
        ]);
        assert_eq!(
            shipped_secret_warnings(&env)
                .iter()
                .map(|warning| warning.key.as_str())
                .collect::<Vec<_>>(),
            [
                "ENCRYPTION_SECRET",
                "ONEUPTIME_SECRET",
                "REGISTER_PROBE_KEY",
                "INBOUND_EMAIL_WEBHOOK_SECRET"
            ]
        );
        // A secret of its own, or incoming email off (unset or a blank domain):
        // nothing to say, whatever the secret.
        assert!(keys(&with(&[
            ("INBOUND_EMAIL_DOMAIN", "inbound.example.com"),
            (
                "INBOUND_EMAIL_WEBHOOK_SECRET",
                " a-long-random-value-of-our-own "
            )
        ]))
        .is_empty());
        assert!(keys(&with(&[("INBOUND_EMAIL_WEBHOOK_SECRET", "your-secret")])).is_empty());
        assert!(keys(&with(&[("INBOUND_EMAIL_DOMAIN", "  ")])).is_empty());
    }

    #[test]
    fn encryption_secret_keeps_its_own_older_rule() {
        // Its rule looks at the start of the value only, and at "secret" exactly.
        for shipped in ["", "  ", "secret", " please-change-this-2 "] {
            assert_eq!(
                keys(&with(&[("ENCRYPTION_SECRET", shipped)])),
                ["ENCRYPTION_SECRET"],
                "{shipped:?}"
            );
        }
        for own in ["Secret", "my-please-change-this-key"] {
            assert!(
                keys(&with(&[("ENCRYPTION_SECRET", own)])).is_empty(),
                "{own:?}"
            );
        }
        // The cluster key's rule takes a placeholder anywhere in the value.
        assert_eq!(
            keys(&with(&[("ONEUPTIME_SECRET", "my-please-change-this-key")])),
            ["ONEUPTIME_SECRET"]
        );
    }
}
