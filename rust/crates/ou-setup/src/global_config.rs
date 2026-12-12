//! The data migration `UpdateGlobalConfigFromEnv`
//! (`Workers/DataMigrations/UpdateGlobalCongfigFromEnv.ts`): a new server's
//! mail and Twilio settings, copied from its configuration into
//! `GlobalConfig`, and the settings of the ClickHouse page of OneUptime
//! Health it starts with (`seedClickhouseCapacitySettings`).
//!
//! The Node release runs it once, when the installation is new, as two
//! updates of the settings row (each counts its `version` up). A new
//! database this release makes gets both with the baseline: its row holds
//! the values the two updates leave ([`baseline_values`]). A database an
//! earlier Rust release made without it gets it as the Node release runs
//! it, from the data migration step ([`update_global_config_from_env`]).

use crate::node_values;
use ou_config::setup::{ClickhouseCapacitySettings, MessagingSettings};
use ou_crypto::encrypt;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The data migration's name.
pub const UPDATE_GLOBAL_CONFIG_FROM_ENV: &str = "UpdateGlobalConfigFromEnv";

/// The settings row's `version` once the Node release's data migrations
/// are through, with the ClickHouse page set from the configuration: one
/// more than the baseline's.
const VERSION_WITH_CAPACITY_SEED: i64 = 3;

/// The ClickHouse page's defaults (`CLICKHOUSE_CAPACITY_DEFAULTS`).
const DEFAULT_PRUNING_THRESHOLD_PERCENT: u32 = 90;
const DEFAULT_PRUNING_TARGET_PERCENT: u32 = 80;

/// What `UpdateGlobalConfigFromEnv` writes from the mail and Twilio
/// settings, column by column, as the Node release's types write it:
/// credentials encrypted with `secret`, a phone number, a host name and an
/// address as `Phone`, `Hostname` and `Email` write them. A value those
/// types refuse is refused, in their words.
pub fn messaging_values(
    messaging: &MessagingSettings,
    secret: &str,
) -> Result<Map<String, Value>, String> {
    // Evaluated where the Node release evaluates each: the host name as
    // the update is built, then the columns in the order the model lists them.
    let smtp_host = if messaging.smtp_host.is_empty() {
        None
    } else {
        Some(node_values::hostname(&messaging.smtp_host)?)
    };
    let smtp_from_email = node_values::email(&messaging.smtp_from_email)?;
    let twilio_phone_number = if messaging.twilio_phone_number.is_empty() {
        None
    } else {
        Some(node_values::phone(&messaging.twilio_phone_number)?)
    };

    let mut values = Map::new();
    values.insert(
        "twilioAccountSID".into(),
        json!(messaging.twilio_account_sid),
    );
    values.insert(
        "twilioAuthToken".into(),
        json!(encrypt(&messaging.twilio_auth_token, secret)),
    );
    values.insert(
        "twilioPrimaryPhoneNumber".into(),
        json!(twilio_phone_number),
    );
    values.insert("smtpUsername".into(), json!(messaging.smtp_username));
    values.insert(
        "smtpPassword".into(),
        json!(encrypt(&messaging.smtp_password, secret)),
    );
    if let Some(smtp_host) = smtp_host {
        values.insert("smtpHost".into(), json!(smtp_host));
    }
    if let Some(port) = node_values::seeded_smtp_port(&messaging.smtp_port) {
        values.insert("smtpPort".into(), json!(port));
    }
    values.insert("isSMTPSecure".into(), json!(messaging.smtp_is_secure));
    values.insert("smtpFromEmail".into(), json!(smtp_from_email));
    values.insert("smtpFromName".into(), json!(messaging.smtp_from_name));
    values.insert(
        "emailServerType".into(),
        json!(if messaging.sendgrid_api_key.is_empty() {
            "Custom SMTP"
        } else {
            "Sendgrid"
        }),
    );
    values.insert("disableSignup".into(), json!(messaging.disable_signup));
    values.insert(
        "sendgridApiKey".into(),
        json!(encrypt(&messaging.sendgrid_api_key, secret)),
    );
    Ok(values)
}

/// A setting of the ClickHouse page that was not used, and why
/// (`ClickhouseCapacitySeedProblem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapacityProblem {
    /// The variable.
    pub variable: &'static str,
    /// What it held, trimmed.
    pub value: String,
    /// Why it was not used.
    pub problem: String,
}

/// The settings of the ClickHouse page a server starts with
/// (`readClickhouseCapacitySeed`): the column and value of each usable
/// one, with its variable, in the order the Node release lists them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CapacitySeed {
    /// Column, variable and value.
    pub values: Vec<(&'static str, &'static str, Value)>,
    /// The settings not used.
    pub problems: Vec<CapacityProblem>,
}

impl CapacitySeed {
    /// The variables used, in order (`getClickhouseCapacitySeedVariables`).
    pub fn variables(&self) -> Vec<&'static str> {
        self.values
            .iter()
            .map(|(_, variable, _)| *variable)
            .collect()
    }

    /// The values, column by column.
    pub fn columns(&self) -> Map<String, Value> {
        self.values
            .iter()
            .map(|(column, _, value)| ((*column).to_string(), value.clone()))
            .collect()
    }

    /// Logs the settings not used, as the Node release does before it
    /// writes the others.
    pub fn log_problems(&self) {
        for problem in &self.problems {
            tracing::warn!(
                "{}={} in this server's configuration was not used for the ClickHouse page of OneUptime Health: {}",
                problem.variable,
                problem.value,
                problem.problem
            );
        }
    }

    /// Logs that the page was set from the configuration.
    pub fn log_seeded(&self) {
        tracing::info!(
            "The ClickHouse page of OneUptime Health was set from this server's configuration: {}. Changes made on that page are kept from now on.",
            self.variables().join(", ")
        );
    }
}

/// `true` or `false`, in any case (`readSwitch`).
fn read_switch(text: &str) -> Option<bool> {
    match text.to_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// A whole percent from 1 to 100 (`readPercent`).
fn read_percent(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits = text.trim_start_matches('0');
    if digits.len() > 3 {
        return None;
    }
    digits
        .parse::<u32>()
        .ok()
        .filter(|percent| (1..=100).contains(percent))
}

/// Reads the ClickHouse page's settings as `readClickhouseCapacitySeed` does.
pub fn read_capacity_seed(settings: &ClickhouseCapacitySettings) -> CapacitySeed {
    let mut seed = CapacitySeed::default();
    let switches = [
        (
            "clickhouseCapacityNotificationEnabled",
            "CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED",
            &settings.notification_enabled,
        ),
        (
            "clickhouseDataPruningEnabled",
            "CLICKHOUSE_DATA_PRUNING_ENABLED",
            &settings.pruning_enabled,
        ),
    ];
    for (column, variable, text) in switches {
        if text.is_empty() {
            continue;
        }
        match read_switch(text) {
            Some(value) => seed.values.push((column, variable, json!(value))),
            None => seed.problems.push(CapacityProblem {
                variable,
                value: text.clone(),
                problem: "it must be true or false.".to_string(),
            }),
        }
    }
    let percents = [
        (
            "clickhouseCapacityNotificationThresholdPercent",
            "CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT",
            &settings.notification_threshold_percent,
        ),
        (
            "clickhouseDataPruningThresholdPercent",
            "CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT",
            &settings.pruning_threshold_percent,
        ),
        (
            "clickhouseDataPruningTargetPercent",
            "CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT",
            &settings.pruning_target_percent,
        ),
    ];
    for (column, variable, text) in percents {
        if text.is_empty() {
            continue;
        }
        match read_percent(text) {
            Some(value) => seed.values.push((column, variable, json!(value))),
            None => seed.problems.push(CapacityProblem {
                variable,
                value: text.clone(),
                problem: "it must be a whole percent from 1 to 100.".to_string(),
            }),
        }
    }

    let percent_of = |column: &str, default: u32| {
        seed.values
            .iter()
            .find(|(name, _, _)| *name == column)
            .and_then(|(_, _, value)| value.as_u64())
            .map_or(default, |value| u32::try_from(value).unwrap_or(default))
    };
    let trigger = percent_of(
        "clickhouseDataPruningThresholdPercent",
        DEFAULT_PRUNING_THRESHOLD_PERCENT,
    );
    let target = percent_of(
        "clickhouseDataPruningTargetPercent",
        DEFAULT_PRUNING_TARGET_PERCENT,
    );
    if target >= trigger {
        for (column, text) in [
            (
                "clickhouseDataPruningThresholdPercent",
                &settings.pruning_threshold_percent,
            ),
            (
                "clickhouseDataPruningTargetPercent",
                &settings.pruning_target_percent,
            ),
        ] {
            let Some(at) = seed.values.iter().position(|(name, _, _)| *name == column) else {
                continue;
            };
            let (_, variable, _) = seed.values.remove(at);
            seed.problems.push(CapacityProblem {
                variable,
                value: text.clone(),
                problem: format!(
                    "the pruning target ({target}%) must be lower than the pruning trigger ({trigger}%)."
                ),
            });
        }
    }
    seed
}

/// What the baseline's settings row is written over with on a new
/// database: what the two updates of `UpdateGlobalConfigFromEnv` leave,
/// and the `version` they count up to.
pub fn baseline_values(
    messaging: &Map<String, Value>,
    capacity: &CapacitySeed,
) -> Map<String, Value> {
    let mut values = messaging.clone();
    if !capacity.values.is_empty() {
        values.extend(capacity.columns());
        values.insert("version".into(), json!(VERSION_WITH_CAPACITY_SEED));
    }
    values
}

/// Writes `values` into the settings row as one update does: its `version`
/// counted up, `updatedAt` now.
async fn update_settings_row(
    pool: &PgPool,
    values: &Map<String, Value>,
) -> Result<(), sqlx::Error> {
    let columns = values
        .keys()
        .map(|column| format!("{0} = r.{0}", crate::quote_identifier(column)))
        .collect::<Vec<_>>()
        .join(", ");
    sqlx::query(&format!(
        "UPDATE \"GlobalConfig\" AS g SET {columns}, \"version\" = g.\"version\" + 1, \"updatedAt\" = now() \
           FROM jsonb_populate_record(NULL::\"GlobalConfig\", $1::jsonb) AS r \
          WHERE g.\"_id\" = $2"
    ))
    .bind(Value::Object(values.clone()))
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    Ok(())
}

/// Sets the ClickHouse page from the configuration, as
/// `seedClickhouseCapacitySettings` does: never fails, and says what it did.
pub async fn seed_capacity_settings(pool: &PgPool, seed: &CapacitySeed) -> bool {
    seed.log_problems();
    if seed.values.is_empty() {
        return false;
    }
    match update_settings_row(pool, &seed.columns()).await {
        Ok(()) => {
            seed.log_seeded();
            true
        }
        Err(err) => {
            tracing::error!(
                "Could not set the ClickHouse page of OneUptime Health from this server's configuration ({}); set them on that page instead.",
                seed.variables().join(", ")
            );
            tracing::error!("{err}");
            false
        }
    }
}

/// Runs `UpdateGlobalConfigFromEnv` on a database whose settings row was
/// made without it: the mail and Twilio settings, then the ClickHouse page.
pub async fn update_global_config_from_env(
    pool: &PgPool,
    messaging: Result<&Map<String, Value>, &str>,
    capacity: &CapacitySeed,
) -> Result<(), String> {
    let messaging = messaging.map_err(str::to_string)?;
    update_settings_row(pool, messaging)
        .await
        .map_err(|err| err.to_string())?;
    seed_capacity_settings(pool, capacity).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messaging() -> MessagingSettings {
        MessagingSettings {
            twilio_account_sid: "fixture-twilio-account".into(),
            twilio_auth_token: "fixture-twilio-auth-value".into(),
            twilio_phone_number: "+1 415 555 0100".into(),
            smtp_username: "fixture-smtp-user".into(),
            smtp_password: String::new(),
            smtp_host: "smtp.fixture.example".into(),
            smtp_port: "2525".into(),
            smtp_is_secure: true,
            smtp_from_email: "Alerts@Fixture.Example".into(),
            smtp_from_name: "Fixture Alerts".into(),
            sendgrid_api_key: String::new(),
            disable_signup: false,
        }
    }

    #[test]
    fn messaging_settings_are_written_as_the_node_release_writes_them() -> Result<(), String> {
        let values = messaging_values(&messaging(), "key-one")?;
        assert_eq!(values["twilioAccountSID"], "fixture-twilio-account");
        assert_eq!(
            values["twilioAuthToken"]
                .as_str()
                .and_then(|token| ou_crypto::decrypt_strict(token, "key-one"))
                .as_deref(),
            Some("fixture-twilio-auth-value")
        );
        // Nothing to encrypt stays nothing.
        assert_eq!(values["smtpPassword"], "");
        assert_eq!(values["twilioPrimaryPhoneNumber"], "+14155550100");
        assert_eq!(values["smtpHost"], "smtp.fixture.example");
        assert_eq!(values["smtpPort"], 2525);
        assert_eq!(values["smtpFromEmail"], "alerts@fixture.example");
        assert_eq!(values["emailServerType"], "Custom SMTP");
        assert_eq!(values.len(), 13);

        let none = messaging_values(
            &MessagingSettings {
                twilio_phone_number: String::new(),
                smtp_host: String::new(),
                smtp_port: "25x".into(),
                smtp_from_email: String::new(),
                sendgrid_api_key: "fixture-sendgrid-value".into(),
                ..messaging()
            },
            "key-one",
        )?;
        assert_eq!(none["twilioPrimaryPhoneNumber"], Value::Null);
        assert_eq!(none["smtpFromEmail"], Value::Null);
        assert_eq!(none["emailServerType"], "Sendgrid");
        assert!(!none.contains_key("smtpHost") && !none.contains_key("smtpPort"));

        for (broken, refused) in [
            (
                MessagingSettings {
                    smtp_host: "bad host".into(),
                    ..messaging()
                },
                "Hostname bad host is not in valid format.",
            ),
            (
                MessagingSettings {
                    smtp_from_email: "nobody".into(),
                    ..messaging()
                },
                "Email nobody is not in valid format.",
            ),
            (
                MessagingSettings {
                    twilio_phone_number: "call me".into(),
                    ..messaging()
                },
                "Phone is not in valid format: call me",
            ),
        ] {
            assert_eq!(
                messaging_values(&broken, "key-one"),
                Err(refused.to_string())
            );
        }
        Ok(())
    }

    fn capacity(values: [&str; 5]) -> ClickhouseCapacitySettings {
        let [notification_enabled, notification_threshold_percent, pruning_enabled, pruning_threshold_percent, pruning_target_percent] =
            values.map(str::to_string);
        ClickhouseCapacitySettings {
            notification_enabled,
            notification_threshold_percent,
            pruning_enabled,
            pruning_threshold_percent,
            pruning_target_percent,
        }
    }

    #[test]
    fn the_clickhouse_page_is_read_as_the_node_release_reads_it() {
        let seed = read_capacity_seed(&capacity(["False", "150", "true", "85", "070"]));
        assert_eq!(
            seed.variables(),
            [
                "CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED",
                "CLICKHOUSE_DATA_PRUNING_ENABLED",
                "CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT",
                "CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT"
            ]
        );
        assert_eq!(seed.columns()["clickhouseDataPruningTargetPercent"], 70);
        assert_eq!(
            seed.problems,
            [CapacityProblem {
                variable: "CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT",
                value: "150".into(),
                problem: "it must be a whole percent from 1 to 100.".into()
            }]
        );

        let crossed = read_capacity_seed(&capacity(["maybe", "", "", "", "95"]));
        assert!(crossed.values.is_empty());
        assert_eq!(
            crossed.problems,
            [
                CapacityProblem {
                    variable: "CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED",
                    value: "maybe".into(),
                    problem: "it must be true or false.".into()
                },
                CapacityProblem {
                    variable: "CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT",
                    value: "95".into(),
                    problem:
                        "the pruning target (95%) must be lower than the pruning trigger (90%)."
                            .into()
                }
            ]
        );
        let both = read_capacity_seed(&capacity(["", "", "", "50", "60"]));
        assert_eq!(both.problems.len(), 2);
        assert!(read_capacity_seed(&capacity(["", "", "", "", ""])) == CapacitySeed::default());
        assert_eq!(read_percent("0100"), Some(100));
        assert_eq!(read_percent("0"), None);
        assert_eq!(read_percent("1000"), None);
        assert_eq!(read_percent("5%"), None);
    }

    #[test]
    fn the_baseline_row_holds_what_both_updates_leave() -> Result<(), String> {
        let messaging = messaging_values(&messaging(), "key-one")?;
        let plain = baseline_values(&messaging, &CapacitySeed::default());
        assert_eq!(plain, messaging);
        let seed = read_capacity_seed(&capacity(["", "", "true", "", ""]));
        let seeded = baseline_values(&messaging, &seed);
        assert_eq!(seeded["clickhouseDataPruningEnabled"], true);
        assert_eq!(seeded["version"], 3);
        Ok(())
    }
}
