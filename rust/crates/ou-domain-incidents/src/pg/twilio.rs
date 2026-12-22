//! [`TwilioAccountSource`] over Node's settings: a project's Twilio configs
//! (`ProjectCallSMSConfig`) and the server's own account - the `GLOBAL_TWILIO_` environment
//! variables when they set it, else the one saved in the Admin Dashboard (`GlobalConfig`).

use super::{decrypted, failed, uuid_of};
use crate::state::DomainError;
use crate::twilio::{is_js_whitespace, js_trim, TwilioAccount, TwilioAccountSource};
use async_trait::async_trait;
use sqlx::PgPool;
use std::collections::HashMap;
use std::fmt;

/// How many of a project's configs are read (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// The row the server's settings are saved in (`ObjectID.getZeroObjectID()`).
const GLOBAL_CONFIG_ID: &str = "00000000-0000-0000-0000-000000000000";

/// The longest phone number a column holds (`ColumnLength.Phone`).
const MAX_PHONE_LENGTH: usize = 30;

/// What a Twilio config is used for (`TwilioConfigUse`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TwilioConfigUse {
    CallsAndSms,
    SmsOnly,
    CallsOnly,
}

const USES: [(TwilioConfigUse, &str); 3] = [
    (TwilioConfigUse::CallsAndSms, "Calls and SMS"),
    (TwilioConfigUse::SmsOnly, "SMS only"),
    (TwilioConfigUse::CallsOnly, "Calls only"),
];

/// A saved use, as `TwilioConfigUses.getUse` reads it: one of the uses as written, else
/// calls and SMS.
fn saved_use(value: Option<&str>) -> TwilioConfigUse {
    USES.iter()
        .find(|(_, name)| Some(*name) == value)
        .map_or(TwilioConfigUse::CallsAndSms, |(using, _)| *using)
}

/// The use the environment names, as `ServerTwilioEnvironment.readUse` reads it: in any case
/// and spelling ("calls-and-sms"), calls and SMS when unset; none for anything else.
fn written_use(value: &str) -> Option<TwilioConfigUse> {
    let comparable = |text: &str| -> String {
        text.chars()
            .filter(char::is_ascii_alphabetic)
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    let written = js_trim(value);
    if written.is_empty() {
        return Some(TwilioConfigUse::CallsAndSms);
    }
    USES.iter()
        .find(|(_, name)| comparable(name) == comparable(written))
        .map(|(using, _)| *using)
}

/// Whether `text` is a phone number to `Phone`: three, three and four digits or so (ITU-T
/// E.123), or 8 to 15 digits once spaces, brackets, dots and hyphens are left out.
fn is_phone(text: &str) -> bool {
    let value = js_trim(text);
    if value.encode_utf16().count() > MAX_PHONE_LENGTH {
        return false;
    }
    let digits: String = value
        .chars()
        .filter(|c| !(is_js_whitespace(*c) || matches!(c, '(' | ')' | '.' | '-')))
        .collect();
    let digits = digits.strip_prefix('+').unwrap_or(&digits);
    (8..=15).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}

/// The numbers of a list (`TwilioPhoneNumbers.parseList`), separated by commas, semicolons
/// or lines; none when one of them is not a phone number, which Node refuses.
fn phone_list(text: Option<&str>) -> Option<Vec<String>> {
    let entries: Vec<String> = text
        .unwrap_or_default()
        .split([',', ';', '\n'])
        .map(|entry| js_trim(entry).to_string())
        .filter(|entry| !entry.is_empty())
        .collect();
    entries
        .iter()
        .all(|entry| is_phone(entry))
        .then_some(entries)
}

/// The columns of an account, as a config or the server's settings hold them.
#[derive(Default)]
struct AccountColumns {
    used_for: Option<String>,
    account_sid: Option<String>,
    auth_token: Option<String>,
    primary_phone_number: Option<String>,
    secondary_phone_numbers: Option<String>,
    sms_phone_numbers: Option<String>,
}

impl AccountColumns {
    /// The account the columns are (`toTwilioConfig`): an account SID, its auth token, a
    /// number to call from unless it is used for SMS only, its lists of numbers each a list
    /// of phone numbers, and - used for SMS only - an SMS number; none without one of them.
    fn account(self) -> Option<TwilioAccount> {
        let account_sid = self.account_sid.filter(|sid| !sid.is_empty())?;
        let auth_token = self.auth_token.filter(|token| !token.is_empty())?;
        let using = saved_use(self.used_for.as_deref());
        if self
            .primary_phone_number
            .as_deref()
            .unwrap_or_default()
            .is_empty()
            && using != TwilioConfigUse::SmsOnly
        {
            return None;
        }
        phone_list(self.secondary_phone_numbers.as_deref())?;
        let sms = phone_list(self.sms_phone_numbers.as_deref())?;
        if using == TwilioConfigUse::SmsOnly && sms.is_empty() {
            return None;
        }
        Some(TwilioAccount {
            account_sid,
            auth_token,
        })
    }
}

/// The `GLOBAL_TWILIO_` environment variables the server was started with
/// (`ServerTwilioEnvironment`): once `GLOBAL_TWILIO_ACCOUNT_SID` is set they are the server's
/// whole account, whatever the Admin Dashboard saved, and with something wrong with them
/// there is none.
#[derive(Clone, Default)]
pub struct ServerTwilioEnvironment {
    values: HashMap<String, String>,
}

/// The auth token is not printed.
impl fmt::Debug for ServerTwilioEnvironment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerTwilioEnvironment")
            .field(
                "is_set",
                &!self.value("GLOBAL_TWILIO_ACCOUNT_SID").is_empty(),
            )
            .finish_non_exhaustive()
    }
}

impl ServerTwilioEnvironment {
    /// The variables of this process.
    pub fn from_process() -> Self {
        Self::from_vars(std::env::vars())
    }

    /// The `GLOBAL_TWILIO_` variables of `vars`.
    pub fn from_vars<K: Into<String>, V: Into<String>>(
        vars: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        Self {
            values: vars
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .filter(|(name, _)| name.starts_with("GLOBAL_TWILIO_"))
                .collect(),
        }
    }

    /// A variable without the whitespace around it, "" when it is not set.
    fn value(&self, name: &str) -> &str {
        self.values.get(name).map_or("", |value| js_trim(value))
    }

    /// None while `GLOBAL_TWILIO_ACCOUNT_SID` is not set: the saved account is the server's.
    /// Else the account they set, when nothing is wrong with them
    /// (`ServerTwilioEnvironment.isUsable`).
    fn account(&self) -> Option<Option<TwilioAccount>> {
        let account_sid = self.value("GLOBAL_TWILIO_ACCOUNT_SID");
        if account_sid.is_empty() {
            return None;
        }
        let auth_token = self.value("GLOBAL_TWILIO_AUTH_TOKEN");
        let primary = self.value("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER");
        let sms = phone_list(Some(self.value("GLOBAL_TWILIO_SMS_PHONE_NUMBERS")));
        let numbers_fit = match written_use(self.value("GLOBAL_TWILIO_USED_FOR")) {
            None => false,
            Some(TwilioConfigUse::SmsOnly) => sms.as_ref().is_some_and(|list| !list.is_empty()),
            Some(_) => !primary.is_empty(),
        };
        let usable = !auth_token.is_empty()
            && numbers_fit
            && (primary.is_empty() || is_phone(primary))
            && phone_list(Some(self.value("GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS"))).is_some()
            && sms.is_some();
        Some(usable.then(|| TwilioAccount {
            account_sid: account_sid.to_string(),
            auth_token: auth_token.to_string(),
        }))
    }
}

/// The Twilio accounts a request to OneUptime's Twilio webhooks may be signed with, read as
/// Node reads them (`TwilioWebhookSignature`): the auth tokens Node keeps encrypted are read
/// with `encryption_secret`, or the previous secret while it is being rotated.
#[derive(Clone)]
pub struct PgTwilioAccounts {
    pool: PgPool,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    environment: ServerTwilioEnvironment,
}

/// The secrets are not printed.
impl fmt::Debug for PgTwilioAccounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgTwilioAccounts")
            .field("environment", &self.environment)
            .finish_non_exhaustive()
    }
}

impl PgTwilioAccounts {
    /// The accounts of `pool`'s database and of `environment`, the auth tokens read with
    /// `encryption_secret` (`ENCRYPTION_SECRET`) or `previous_encryption_secret`
    /// (`ENCRYPTION_SECRET_PREVIOUS`).
    pub fn new(
        pool: PgPool,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
        environment: ServerTwilioEnvironment,
    ) -> Self {
        Self {
            pool,
            encryption_secret: encryption_secret.into(),
            previous_encryption_secret: previous_encryption_secret.filter(|s| !s.is_empty()),
            environment,
        }
    }

    fn columns(&self, row: AccountRow) -> AccountColumns {
        AccountColumns {
            used_for: row.0,
            account_sid: row.1,
            auth_token: decrypted(
                row.2,
                &self.encryption_secret,
                self.previous_encryption_secret.as_deref(),
            ),
            primary_phone_number: row.3,
            secondary_phone_numbers: row.4,
            sms_phone_numbers: row.5,
        }
    }
}

type AccountRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

#[async_trait]
impl TwilioAccountSource for PgTwilioAccounts {
    /// The project's configs that are Twilio's (`providerType`, Twilio when it names no
    /// provider OneUptime knows) and read as an account.
    async fn project_accounts(&self, project_id: &str) -> Result<Vec<TwilioAccount>, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let rows: Vec<(Option<String>, AccountRow)> = sqlx::query_as::<_, (Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>)>(
            r#"SELECT "providerType", "usedFor", "twilioAccountSID", "twilioAuthToken",
                   "twilioPrimaryPhoneNumber", "twilioSecondaryPhoneNumbers", "twilioSmsPhoneNumbers"
               FROM "ProjectCallSMSConfig" WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, "_id" LIMIT $2"#,
        )
        .bind(project_id)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?
        .into_iter()
        .map(|(provider, used_for, sid, token, primary, secondary, sms)| {
            (provider, (used_for, sid, token, primary, secondary, sms))
        })
        .collect();
        Ok(rows
            .into_iter()
            .filter(|(provider, _)| is_twilio(provider.as_deref()))
            .filter_map(|(_, row)| self.columns(row).account())
            .collect())
    }

    /// The account the environment sets, else the one saved; none when the saved one cannot
    /// be read.
    async fn server_account(&self) -> Option<TwilioAccount> {
        if let Some(account) = self.environment.account() {
            return account;
        }
        let row: AccountRow = sqlx::query_as(
            r#"SELECT "twilioUsedFor", "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
                   "twilioSecondaryPhoneNumbers", "twilioSmsPhoneNumbers"
               FROM "GlobalConfig" WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()?;
        self.columns(row).account()
    }
}

/// Whether a project sends SMS - or, with `is_call`, makes calls - through a Twilio account of
/// its own (`ProjectCallSMSConfigService.getProjectDefaultTwilioConfig`): its first config, by
/// when it was made, that is the default for the kind (`isProjectDefaultForSms`,
/// `isProjectDefaultForCalls`) - else the first that is the default for anything
/// (`isProjectDefault`) - when that config is Twilio's and holds a whole account
/// (`toTwilioConfig`). A default that is another provider's, or holds no whole account, is
/// passed over for the server's own account, and the project has none of its own.
pub async fn has_project_default_twilio_account(
    pool: &PgPool,
    project_id: uuid::Uuid,
    is_call: bool,
    encryption_secret: &str,
    previous_encryption_secret: Option<&str>,
) -> Result<bool, DomainError> {
    let kind_column = if is_call {
        "isProjectDefaultForCalls"
    } else {
        "isProjectDefaultForSms"
    };
    let mut found: Option<(Option<String>, AccountRow)> = None;
    for column in [kind_column, "isProjectDefault"] {
        let row = sqlx::query_as::<_, (Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>)>(
            sqlx::AssertSqlSafe(format!(
                r#"SELECT "providerType", "usedFor", "twilioAccountSID", "twilioAuthToken",
                       "twilioPrimaryPhoneNumber", "twilioSecondaryPhoneNumbers", "twilioSmsPhoneNumbers"
                   FROM "ProjectCallSMSConfig"
                   WHERE "projectId" = $1 AND "{column}" = true AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC, "_id" ASC LIMIT 1"#
            )),
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(failed)?;
        if let Some((provider, used_for, sid, token, primary, secondary, sms)) = row {
            found = Some((provider, (used_for, sid, token, primary, secondary, sms)));
            break;
        }
    }
    let Some((provider, row)) = found else {
        return Ok(false);
    };
    if !is_twilio(provider.as_deref()) {
        return Ok(false);
    }
    let columns = AccountColumns {
        used_for: row.0,
        account_sid: row.1,
        auth_token: decrypted(row.2, encryption_secret, previous_encryption_secret),
        primary_phone_number: row.3,
        secondary_phone_numbers: row.4,
        sms_phone_numbers: row.5,
    };
    Ok(columns.account().is_some())
}

/// Whether a config is Twilio's (`CallAndSmsProviderTypes.toProviderType`): one that names
/// no provider OneUptime knows is.
fn is_twilio(provider: Option<&str>) -> bool {
    const OTHER_PROVIDERS: [&str; 12] = [
        "Gateway",
        "HTTP Template",
        "SMPP",
        "SNPP",
        "AWS End User Messaging",
        "Amazon SNS",
        "Telnyx",
        "Vonage",
        "Plivo",
        "Azure Communication Services",
        "Sinch",
        "SIP Voice Gateway",
    ];
    !provider.is_some_and(|name| OTHER_PROVIDERS.contains(&name))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn sid() -> String {
        format!("A{}{}", "C", "0".repeat(32))
    }

    fn token() -> String {
        ["auth", "token", "of", "the", "server"].join("-")
    }

    fn accounts(vars: &[(&str, &str)]) -> Result<PgTwilioAccounts, Box<dyn std::error::Error>> {
        let pool = PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none")?;
        Ok(PgTwilioAccounts::new(
            pool,
            "secret",
            Some(String::new()),
            ServerTwilioEnvironment::from_vars(vars.iter().copied()),
        ))
    }

    #[tokio::test]
    async fn the_environment_is_the_server_s_whole_account_once_it_names_one() -> TestResult {
        let (sid, token) = (sid(), token());
        let set = |more: &[(&'static str, &'static str)]| -> Vec<(String, String)> {
            let mut vars = vec![
                ("GLOBAL_TWILIO_ACCOUNT_SID".to_string(), format!(" {sid}\n")),
                ("GLOBAL_TWILIO_AUTH_TOKEN".to_string(), token.clone()),
            ];
            vars.extend(more.iter().map(|(k, v)| (k.to_string(), v.to_string())));
            vars
        };
        let read = |vars: Vec<(String, String)>| -> Result<Option<TwilioAccount>, Box<dyn std::error::Error>> {
            let environment = ServerTwilioEnvironment::from_vars(vars);
            Ok(environment.account().ok_or("the variables set the account")?)
        };
        let account = TwilioAccount {
            account_sid: sid.clone(),
            auth_token: token.clone(),
        };
        let primary = ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+1 (415) 555-0100");
        assert_eq!(read(set(&[primary]))?, Some(account.clone()));
        assert_eq!(
            read(set(&[primary, ("GLOBAL_TWILIO_USED_FOR", "CALLS_ONLY")]))?,
            Some(account.clone())
        );
        assert_eq!(
            read(set(&[
                ("GLOBAL_TWILIO_USED_FOR", "sms-only"),
                (
                    "GLOBAL_TWILIO_SMS_PHONE_NUMBERS",
                    "+14155550100; +447700900123"
                )
            ]))?,
            Some(account)
        );
        // Each thing wrong with them leaves the server without an account.
        for wrong in [
            vec![],
            vec![primary, ("GLOBAL_TWILIO_USED_FOR", "pagers")],
            vec![("GLOBAL_TWILIO_USED_FOR", "sms-only")],
            vec![("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "555")],
            vec![
                primary,
                (
                    "GLOBAL_TWILIO_SECONDARY_PHONE_NUMBERS",
                    "+14155550100, call me",
                ),
            ],
            vec![primary, ("GLOBAL_TWILIO_SMS_PHONE_NUMBERS", "x")],
        ] {
            assert_eq!(read(set(&wrong))?, None, "{wrong:?}");
        }
        let mut without_token = set(&[primary]);
        without_token.retain(|(name, _)| name != "GLOBAL_TWILIO_AUTH_TOKEN");
        assert_eq!(read(without_token)?, None);

        // Without an account SID they set nothing, and the saved account is read.
        let unset =
            ServerTwilioEnvironment::from_vars([("GLOBAL_TWILIO_AUTH_TOKEN", "x"), ("HOME", "/")]);
        assert!(unset.account().is_none());
        assert!(format!("{unset:?}").contains("is_set: false"));
        assert!(!format!("{:?}", ServerTwilioEnvironment::from_process()).is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn the_server_s_account_from_the_environment_is_answered_without_the_database(
    ) -> TestResult {
        let store = accounts(&[
            ("GLOBAL_TWILIO_ACCOUNT_SID", "AC1"),
            ("GLOBAL_TWILIO_AUTH_TOKEN", "t"),
            ("GLOBAL_TWILIO_USED_FOR", "sms-only"),
        ])?;
        assert_eq!(store.server_account().await, None);
        let printed = format!("{store:?}");
        assert!(printed.contains("PgTwilioAccounts") && !printed.contains("secret"));
        assert_eq!(store.project_accounts("not-a-project").await?, Vec::new());
        Ok(())
    }

    #[test]
    fn a_config_is_an_account_with_what_its_use_needs() -> Result<(), Box<dyn std::error::Error>> {
        let config =
            |used_for: Option<&str>, primary: Option<&str>, sms: Option<&str>| AccountColumns {
                used_for: used_for.map(str::to_string),
                account_sid: Some(sid()),
                auth_token: Some(token()),
                primary_phone_number: primary.map(str::to_string),
                secondary_phone_numbers: Some("+447700900123".to_string()),
                sms_phone_numbers: sms.map(str::to_string),
            };
        assert!(config(None, Some("+14155550100"), None).account().is_some());
        assert!(config(Some("Calls only"), None, None).account().is_none());
        assert!(config(Some("SMS only"), None, Some("+14155550100"))
            .account()
            .is_some());
        assert!(config(Some("SMS only"), None, Some("")).account().is_none());
        assert!(config(Some("SMS only"), None, Some("not a number"))
            .account()
            .is_none());
        assert!(AccountColumns::default().account().is_none());
        let without_token = AccountColumns {
            auth_token: Some(String::new()),
            ..config(None, Some("+14155550100"), None)
        };
        assert!(without_token.account().is_none());
        assert!(is_twilio(None) && is_twilio(Some("Twilio")) && is_twilio(Some("Something new")));
        assert!(!is_twilio(Some("Telnyx")));
        assert!(!is_phone(&"1".repeat(31)));
        Ok(())
    }
}
