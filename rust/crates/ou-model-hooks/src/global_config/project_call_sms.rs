//! What a project's own Twilio account is held to (`ProjectCallSMSConfigService`): its SMS
//! numbers, its voice, and the number that what it is used for takes, by the rules of the
//! server's own account. The hooks that keep a project's call and SMS settings ask here.

use super::validation::{
    settle_call_voice, twilio_missing_number_error, twilio_update_error,
    validate_twilio_sms_numbers,
};
use ou_db_pg::{unwrap_typed_wire_scalar, DbError, PgRow};

/// A project's columns of the use and the numbers, with the names the server's settings have.
const USE_AND_NUMBERS: [(&str, &str); 3] = [
    ("usedFor", "twilioUsedFor"),
    ("twilioPrimaryPhoneNumber", "twilioPrimaryPhoneNumber"),
    ("twilioSmsPhoneNumbers", "twilioSmsPhoneNumbers"),
];

/// The use and the numbers `config` holds or writes, as the server's rules read them.
fn use_and_numbers(config: &PgRow) -> Result<PgRow, DbError> {
    let mut named = PgRow::new();
    for (column, servers) in USE_AND_NUMBERS {
        if let Some(value) = config.get(column) {
            named.insert(servers.to_string(), unwrap_typed_wire_scalar(value)?);
        }
    }
    Ok(named)
}

/// Refuses SMS numbers that are none and a voice OneUptime does not offer in what is `written`,
/// and puts the voice into the form it is stored in.
pub fn settle_project_twilio(written: &mut PgRow) -> Result<(), DbError> {
    validate_twilio_sms_numbers(written)?;
    settle_call_voice(written)
}

/// Refuses a new account without the number that what it is used for takes.
pub fn check_new_project_twilio(account: &PgRow) -> Result<(), DbError> {
    let refusal = twilio_missing_number_error(&use_and_numbers(account)?);
    refusal.map_or(Ok(()), |refusal| Err(DbError::BadData(refusal)))
}

/// Refuses an update that changes what the `stored` account is used for, or its numbers, and
/// leaves it without the one its use takes.
pub fn check_project_twilio_update(stored: &PgRow, written: &PgRow) -> Result<(), DbError> {
    let refusal = twilio_update_error(&use_and_numbers(stored)?, &use_and_numbers(written)?);
    refusal.map_or(Ok(()), |refusal| Err(DbError::BadData(refusal)))
}
