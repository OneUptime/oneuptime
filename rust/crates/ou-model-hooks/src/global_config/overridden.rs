//! The server's settings that variables of its environment decide over.

use super::hooks::touches_any;
use super::{
    CALL_PROVIDER_COLUMNS, EMAIL_SETTINGS_COLUMNS, PROVIDER_OF_BOTH_COLUMNS, SMS_PROVIDER_COLUMNS,
    TWILIO_ACCOUNT_COLUMNS,
};
use crate::set_by_environment::{
    SetByEnvironment, CALL_PROVIDER, CALL_VOICE, EMAIL_SETTINGS, PROJECT_CALL_VOICES,
    SMS_AND_CALL_PROVIDER, SMS_PROVIDER, TWILIO_ACCOUNT,
};
use ou_config::EnvSource;
use ou_db_pg::{DbError, InteractionProps, PgRow};

/// Columns that count for nothing while every one of `variables` is set.
struct Overridden {
    columns: &'static [&'static str],
    variables: &'static [&'static str],
    by: SetByEnvironment,
}

static OVERRIDDEN: [Overridden; 7] = [
    Overridden {
        columns: EMAIL_SETTINGS_COLUMNS,
        variables: &["GLOBAL_EMAIL_SERVER_TYPE"],
        by: EMAIL_SETTINGS,
    },
    Overridden {
        columns: TWILIO_ACCOUNT_COLUMNS,
        variables: &["GLOBAL_TWILIO_ACCOUNT_SID"],
        by: TWILIO_ACCOUNT,
    },
    Overridden {
        columns: &["twilioCallVoice"],
        variables: &["GLOBAL_TWILIO_CALL_VOICE"],
        by: CALL_VOICE,
    },
    Overridden {
        columns: &["letProjectsChooseCallVoice"],
        variables: &["GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE"],
        by: PROJECT_CALL_VOICES,
    },
    Overridden {
        columns: SMS_PROVIDER_COLUMNS,
        variables: &["GLOBAL_SMS_PROVIDER"],
        by: SMS_PROVIDER,
    },
    Overridden {
        columns: CALL_PROVIDER_COLUMNS,
        variables: &["GLOBAL_CALL_PROVIDER"],
        by: CALL_PROVIDER,
    },
    // With one of the two set, it still counts for the other.
    Overridden {
        columns: PROVIDER_OF_BOTH_COLUMNS,
        variables: &["GLOBAL_SMS_PROVIDER", "GLOBAL_CALL_PROVIDER"],
        by: SMS_AND_CALL_PROVIDER,
    },
];

/// Refuses a save of what the variables of this process decide over. What OneUptime writes
/// itself is not asked.
pub(super) fn assert_not_set_by_environment(
    data: &PgRow,
    props: &InteractionProps,
    is_billing_enabled: bool,
) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    // As the process holds them. None of these is read from a `*_FILE` secret, so that a secret
    // file that cannot be read hides none of them.
    let env = EnvSource::from_os_pairs(std::env::vars_os());
    let refused = OVERRIDDEN.iter().find(|overridden| {
        touches_any(data, overridden.columns)
            && overridden
                .variables
                .iter()
                .all(|variable| env.get_non_empty(variable).is_some())
            // A server that bills its projects lets none of them choose, whatever the variable
            // says: such a save has a refusal of its own.
            && !(is_billing_enabled && overridden.by == PROJECT_CALL_VOICES)
    });
    refused.map_or(Ok(()), |overridden| Err(overridden.by.refusal()))
}
