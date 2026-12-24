//! An account OneUptime writes for somebody itself, straight into the table: one an identity
//! provider makes through SCIM, and one for somebody who buys through Vercel.

use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps, PgRow, PgService};
use uuid::Uuid;

/// Tells of the account `id`, once it is written for good, as of every other new one
/// (`UserService.onCreateSuccess`): the people who run the server read of it in their Slack
/// channel, and it counts as a sign-up. The account stays whatever fails here: the log says so.
pub(crate) async fn tell_of_new_account(records: &PgService, id: Uuid) {
    if let Err(error) = announce(records, id).await {
        tracing::error!("Nobody could be told of the new account {id}: {error}");
    }
}

async fn announce(records: &PgService, id: Uuid) -> Result<(), DbError> {
    let accounts = find_table("User").ok_or(DbError::NotFound("User".to_string()))?;
    let made = CreateBy::new(PgRow::new(), InteractionProps::root());
    records.announce_create(accounts, id, made).await?;
    Ok(())
}
