//! At which addresses the projects of OneUptime Cloud have accounts made for other people.
//!
//! OneUptime Cloud makes no account at a disposable email service, nor at a domain its master admin
//! blocked ([`email_domain_blocklist`]). An invitation and an identity provider's SCIM connection
//! make an account for an address that has none, so they ask here first. An account an address has
//! already is left as it is: it is invited and provisioned as before.
//!
//! A self-hosted server's projects belong to the people who run it, who invite and provision whom
//! they like: there nobody asks.

use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_security::email_domain_blocklist;
use serde_json::{Map, Value};

/// What whoever would have OneUptime Cloud make an account at `email` is told, in the words of a
/// sign-up; `None` when it may have one.
pub async fn cloud_account_refusal(
    service: &PgService,
    email: &str,
) -> Result<Option<&'static str>, DbError> {
    let blocked = blocked_email_domains(service).await?;
    Ok(email_domain_blocklist::account_refusal(
        email,
        true,
        blocked.as_deref(),
    ))
}

/// The email domains this server's master admin blocked, as typed
/// (`GlobalConfig.blockedEmailDomains`); `None` when none is.
pub(crate) async fn blocked_email_domains(service: &PgService) -> Result<Option<String>, DbError> {
    let Some(table) = find_table("GlobalConfig") else {
        return Ok(None);
    };
    let select = Map::from_iter([("blockedEmailDomains".to_string(), Value::Bool(true))]);
    let root = InteractionProps::root_no_hooks();
    let found = service
        .find_by(table, Map::new(), Some(&select), None, 0, 1, &root, false)
        .await?;
    Ok(found
        .rows
        .first()
        .and_then(|row| row.get("blockedEmailDomains"))
        .and_then(Value::as_str)
        .map(str::to_string))
}
