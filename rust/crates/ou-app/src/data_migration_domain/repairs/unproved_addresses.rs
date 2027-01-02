//! Accounts whose address counts as verified although nobody has proved it
//! (`Repair:AddressesNobodyProvedAreKnown`).
//!
//! A server that cannot send email signs whoever signs up in at once. Earlier builds did not
//! note that nobody had proved the address, so the password that somebody else chose for it went
//! on working once its owner signed in another way.

use crate::identity::SignInEmailStatus;
use ou_workers::ExecutorDeps;

/// Notes it of the accounts that somebody chose a password for, on a self-hosted server that
/// cannot send email. Which of them their owners made, nothing says. Not of the master admins':
/// the first had the server's setup token, and another master admin knows the others.
///
/// Releases up to 18.0.0 did not keep which passwords OneUptime had made up. So the accounts that
/// single sign-on, Google, Microsoft or SCIM made there are noted too: nothing tells them from the
/// others.
///
/// Nor anything where email is set up. There an address is proved before anybody signs in, but only
/// since 17.1.0: up to 17.0.0 a self-hosted server took the address of every sign-up as proved.
/// Those accounts are left alone on purpose. Nearly every account of a self-hosted server is that
/// old, and taking the passwords of all of them away is out of proportion to the few that a
/// stranger may have made.
///
/// It fails while the email settings cannot be read, and so runs again.
pub(super) async fn note(deps: &ExecutorDeps) -> Result<(), String> {
    if crate::billing_enabled(&deps.env) {
        return Ok(());
    }
    let email = SignInEmailStatus::new(&deps.env, deps.pool.clone());
    if email.is_set_up().await.map_err(|error| error.to_string())? {
        return Ok(());
    }
    let noted = sqlx::query(
        r#"UPDATE "User" SET "isEmailUnproved" = true
           WHERE "isEmailVerified" AND "isMasterAdmin" IS NOT TRUE
             AND "password" <> '' AND "isPasswordGenerated" IS NOT TRUE
             AND "deletedAt" IS NULL"#,
    )
    .execute(&deps.pool)
    .await
    .map_err(|error| error.to_string())?;
    tracing::info!(
        accounts = noted.rows_affected(),
        "Accounts whose address nobody has proved are known."
    );
    Ok(())
}
