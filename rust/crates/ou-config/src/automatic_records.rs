//! What OneUptime opens by itself, and the switches that stop it in an emergency.

use crate::EnvSource;
use std::time::Duration;

/// How long until somebody looks again whether a record that was held back is opened now, where
/// no check comes by itself.
pub const HELD_BACK_FOR: Duration = Duration::from_secs(15 * 60);

/// A record that OneUptime opens by itself once it finds a reason to: a monitor that fails, a
/// detection, a budget that is over its amount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomaticRecord {
    /// An incident.
    Incident,
    /// An alert.
    Alert,
}

impl AutomaticRecord {
    /// The setting that stops it.
    const fn switch(self) -> &'static str {
        match self {
            Self::Incident => "DISABLE_AUTOMATIC_INCIDENT_CREATION",
            Self::Alert => "DISABLE_AUTOMATIC_ALERT_CREATION",
        }
    }
}

impl EnvSource {
    /// Whether this server opens such records by itself.
    ///
    /// Whoever finds a reason to open one asks this first. While it does not, what is open is
    /// resolved as ever, and what would have been opened is not taken for opened: the next look
    /// after the switch is off again opens it, if the reason still holds. A record that somebody
    /// asks for is made whatever this says.
    pub fn opens_automatically(&self, record: AutomaticRecord) -> bool {
        !self.is_switch_on(record.switch())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_switch_stops_the_records_it_names_and_no_other() {
        let both = [AutomaticRecord::Incident, AutomaticRecord::Alert];
        let opened = |env: &EnvSource| both.map(|record| env.opens_automatically(record));
        let mut env = EnvSource::new();
        assert_eq!(opened(&env), [true, true]);
        for (value, opens) in [
            (" TRUE ", false),
            ("false", true),
            ("", true),
            ("maybe", true),
        ] {
            env.set("DISABLE_AUTOMATIC_INCIDENT_CREATION", value);
            assert_eq!(opened(&env), [opens, true], "{value:?}");
        }
        env.set("DISABLE_AUTOMATIC_ALERT_CREATION", "true");
        assert_eq!(opened(&env), [true, false]);
    }
}
