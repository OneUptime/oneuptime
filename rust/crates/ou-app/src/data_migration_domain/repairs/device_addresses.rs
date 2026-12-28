//! The addresses of phones and browsers leave the logs of pushes
//! (`Repair:LogsWithoutTheAddressesOfDevices`, #18157).
//!
//! When nobody answered a push, an earlier build of this server wrote down where it had sent it.
//! Whoever has that address can send to the device, so its owner alone may know it, and a whole
//! project reads these logs.

use ou_notifications::webhook_address::WEBHOOK_ADDRESS_MASK;
use ou_workers::ExecutorDeps;
use sqlx::AssertSqlSafe;

/// Such an address as it is quoted: what stays of it, and the secret rest. The text may have been
/// cut there, so nothing need follow. One that is masked already is not found.
const QUOTED_ADDRESS: &str =
    r#"((?:for url \(|Web Push endpoint ')https?://[^/ )'"]+/)[^ )'"\\•][^ )'"\\]*"#;

/// Where they are, with what is written there instead: the push log, the lines of pages, and what
/// the server knows of its own sending.
const CHANGES: [(&str, &str, &str); 3] = [
    (
        "PushNotificationLog",
        "statusMessage",
        r#"left(regexp_replace("statusMessage", $1, $2, 'g'), 500)"#,
    ),
    (
        "UserOnCallLogTimeline",
        "statusMessage",
        r#"left(regexp_replace("statusMessage", $1, $2, 'g'), 500)"#,
    ),
    (
        "GlobalConfig",
        "serverSendingHealth",
        r#"regexp_replace("serverSendingHealth"::text, $1, $2, 'g')::jsonb"#,
    ),
];

/// Masks them, each kept by its scheme, host and port.
pub(super) async fn mask(deps: &ExecutorDeps) -> Result<(), String> {
    let mut texts = 0;
    for (table, column, masked) in CHANGES {
        let change =
            format!(r#"UPDATE "{table}" SET "{column}" = {masked} WHERE "{column}"::text ~ $1"#);
        texts += sqlx::query(AssertSqlSafe(change))
            .bind(QUOTED_ADDRESS)
            .bind(format!(r"\1{WEBHOOK_ADDRESS_MASK}"))
            .execute(&deps.pool)
            .await
            .map_err(|error| error.to_string())?
            .rows_affected();
    }
    tracing::info!(
        texts,
        "No log of a push has the address of a phone or a browser any more."
    );
    Ok(())
}
