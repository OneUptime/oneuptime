//! What environment variables set. While they are set, what is saved for it counts for nothing,
//! or is written over as OneUptime starts again, so a save of it over the API (the Admin
//! Dashboard's, Terraform's, a script's) is refused, with one sentence that says where it is
//! changed. The Admin Dashboard shows it with the same sentence, and offers no change of it there
//! (`SetByEnvironment.ts`).
//!
//! These are the settings of the list with an `overridesPage`. A starting value
//! (`startingValueOf`) is none of them: once its page is saved, the page holds it.

mod records;

pub use records::{is_held_to_the_environment, SetColumns, SetRecords};

use ou_db_pg::DbError;

/// Something that environment variables set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SetByEnvironment {
    /// What it is, as its refusal begins.
    what: &'static str,
    /// Its variable, or with a `*` all those whose names begin so.
    variables: &'static str,
    /// Where the Helm chart's values hold it.
    helm_value: &'static str,
}

pub(crate) const EMAIL_SETTINGS: SetByEnvironment = SetByEnvironment {
    what: "This server's email settings",
    variables: "GLOBAL_EMAIL_*",
    helm_value: "email",
};

pub(crate) const TWILIO_ACCOUNT: SetByEnvironment = SetByEnvironment {
    what: "This server's Twilio account",
    variables: "GLOBAL_TWILIO_*",
    helm_value: "twilio",
};

pub(crate) const CALL_VOICE: SetByEnvironment = SetByEnvironment {
    what: "The voice of this server's calls",
    variables: "GLOBAL_TWILIO_CALL_VOICE",
    helm_value: "twilio.callVoice",
};

pub(crate) const PROJECT_CALL_VOICES: SetByEnvironment = SetByEnvironment {
    what: "Whether projects choose the voice of their calls",
    variables: "GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE",
    helm_value: "twilio.letProjectsChooseCallVoice",
};

pub(crate) const SMS_PROVIDER: SetByEnvironment = SetByEnvironment {
    what: "This server's SMS provider",
    variables: "GLOBAL_SMS_PROVIDER",
    helm_value: "smsProvider",
};

pub(crate) const CALL_PROVIDER: SetByEnvironment = SetByEnvironment {
    what: "This server's call provider",
    variables: "GLOBAL_CALL_PROVIDER",
    helm_value: "callProvider",
};

/// What is chosen for SMS and calls together, once each of the two has a variable.
pub(crate) const SMS_AND_CALL_PROVIDER: SetByEnvironment = SetByEnvironment {
    what: "What this server sends SMS and calls through",
    variables: "GLOBAL_SMS_PROVIDER and GLOBAL_CALL_PROVIDER",
    helm_value: "smsProvider and callProvider",
};

const LLM_PROVIDER: SetByEnvironment = SetByEnvironment {
    what: "This global LLM provider",
    variables: "GLOBAL_LLM_PROVIDER_*",
    helm_value: "vllm.globalProvider, extraEnv",
};

const GLOBAL_PROBE: SetByEnvironment = SetByEnvironment {
    what: "The name or description of this global probe",
    variables: "GLOBAL_PROBE_*",
    helm_value: "probes",
};

impl SetByEnvironment {
    /// Why a save of it is refused, and where it is changed.
    pub(crate) fn refusal(&self) -> DbError {
        self.refusal_to("changed")
    }

    /// Why a delete of it is refused.
    fn refusal_to_delete(&self) -> DbError {
        self.refusal_to("deleted")
    }

    fn refusal_to(&self, be: &str) -> DbError {
        let Self {
            what,
            variables,
            helm_value,
        } = self;
        DbError::BadData(format!(
            "{what} cannot be {be} here: set by {variables} in config.env ({helm_value} in the Helm chart's values). Change it there and restart OneUptime."
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_config::settings_list::settings_list;

    /// Each names its variables and its place in the chart as the list of settings has them, and
    /// no setting that decides over a page of the Admin Dashboard is without a refusal.
    #[test]
    fn every_setting_that_decides_over_a_page_has_its_refusal() {
        let refusals = [
            CALL_VOICE,
            PROJECT_CALL_VOICES,
            TWILIO_ACCOUNT,
            EMAIL_SETTINGS,
            SMS_PROVIDER,
            CALL_PROVIDER,
            LLM_PROVIDER,
            GLOBAL_PROBE,
        ];
        let deciding: Vec<_> = settings_list()
            .iter()
            .filter(|setting| setting.overrides_page.is_some())
            .collect();
        assert!(!deciding.is_empty());
        for setting in deciding {
            let refusal = refusals.iter().find(|refusal| {
                let begins = refusal.variables.trim_end_matches('*');
                setting.name.starts_with(begins)
            });
            let in_the_chart = setting.helm_value.as_deref();
            assert!(
                refusal.is_some_and(|refusal| {
                    in_the_chart.is_none_or(|value| value.starts_with(refusal.helm_value))
                }),
                "{} has no refusal that names it as the list does: {refusal:?}",
                setting.name
            );
        }
    }
}
