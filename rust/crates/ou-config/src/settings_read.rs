//! The settings OneUptime's services read, and the ones OneUptime knows that
//! nothing reads (#14400).
//!
//! `npm run generate-settings` writes both lists from the code itself
//! (`Scripts/Settings/Config/ReadByCode.ts`): `settings_read.txt` names each
//! setting of the list the Rust services' code reads, `settings_not_read.txt`
//! each one nothing reads any more, with why. Before them, about 250 settings
//! that only the Node.js server had read were still in `config.example.env`,
//! the chart and the docs, and an install that set one heard nothing: the
//! server now names each one set when it starts, and `oneuptime doctor` each
//! one `config.env` sets.

use crate::settings_list::{read_setting_value, settings_list, SettingType, SettingValueState};
use crate::{ConfigWarning, EnvSource};

/// Every setting the Rust services read, a name a line, `#` lines aside.
const SETTINGS_READ: &str = include_str!("settings_read.txt");

/// Every setting nothing reads: its name, the last release that shipped
/// it, why it does nothing, and the values a release ships for it, a tab
/// between each.
const SETTINGS_NOT_READ: &str = include_str!("settings_not_read.txt");

/// A setting OneUptime knows that nothing reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingNotRead {
    /// The environment variable: `TELEMETRY_FANIN_MAX_PENDING_ROWS`.
    pub name: &'static str,
    /// Why it does nothing, as one sentence for whoever set it.
    pub why: &'static str,
    /// The last release that shipped it, once no release does; `None` while
    /// `config.example.env` and the chart still hold it.
    pub last_shipped_in: Option<&'static str>,
    /// The values a release ships for it, a tab between each: a setting
    /// still at one of them was not set by anyone.
    pub shipped: &'static str,
}

impl SettingNotRead {
    /// The values a release ships for it.
    pub fn shipped_values(&self) -> impl Iterator<Item = &'static str> {
        self.shipped.split('\t').filter(|value| !value.is_empty())
    }

    /// Whether `value` sets it: not empty, and not a value a release ships,
    /// which is in config.env and the chart's values without anyone
    /// choosing it.
    pub fn is_set_by(&self, value: &str) -> bool {
        let value = value.trim();
        !value.is_empty() && !self.shipped_values().any(|shipped| shipped == value)
    }
}

/// The lines of a generated list that hold a setting.
fn listed_lines(text: &'static str) -> impl Iterator<Item = &'static str> {
    text.lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

/// Every setting of the list the Rust services' code reads.
pub fn settings_read() -> impl Iterator<Item = &'static str> {
    listed_lines(SETTINGS_READ)
}

/// Whether the Rust services' code reads `name`, a setting of the list.
pub fn is_setting_read(name: &str) -> bool {
    settings_read().any(|read| read == name)
}

/// Every setting OneUptime knows that nothing reads, by name.
pub fn settings_not_read() -> impl Iterator<Item = SettingNotRead> {
    listed_lines(SETTINGS_NOT_READ).map(|line| {
        let mut columns = line.splitn(4, '\t');
        let name = columns.next().unwrap_or_default().trim();
        let last_shipped_in = columns
            .next()
            .map(str::trim)
            .filter(|last| !last.is_empty());
        let why = columns.next().unwrap_or_default().trim();
        SettingNotRead {
            name,
            why,
            last_shipped_in,
            shipped: columns.next().unwrap_or_default(),
        }
    })
}

/// The setting `name` when nothing reads it.
pub fn setting_not_read(name: &str) -> Option<SettingNotRead> {
    settings_not_read().find(|setting| setting.name == name)
}

/// What OneUptime says of `setting` when it is set: what it is, why it
/// does nothing, and what to do.
pub fn describe_setting_not_read(setting: &SettingNotRead) -> String {
    let why = if setting.why.is_empty() {
        "Nothing in this release of OneUptime reads it."
    } else {
        setting.why
    };
    format!(
        "{} is set, and OneUptime does not read it: {} Remove it from config.env, or from the Helm chart's values and extraEnv.",
        setting.name, why
    )
}

/// A warning for each setting `env` sets that nothing reads (to anything
/// but empty, or a value a release ships): the server says them as it
/// starts.
pub fn settings_set_and_not_read(env: &EnvSource) -> Vec<ConfigWarning> {
    settings_not_read()
        .filter(|setting| {
            env.get(setting.name)
                .is_some_and(|value| setting.is_set_by(value))
        })
        .map(|setting| ConfigWarning {
            key: setting.name.to_string(),
            message: describe_setting_not_read(&setting),
        })
        .collect()
}

/// What OneUptime says of the switch `name` when it is set to `raw`, which
/// is neither true nor false: what it uses instead, and what to write.
pub(crate) fn switch_not_understood(
    name: &str,
    raw: &str,
    is_exact: bool,
    default_value: Option<&str>,
) -> ConfigWarning {
    let reason = if is_exact {
        "expected true or false, exactly as written"
    } else {
        "expected true or false"
    };
    let instead = default_value.map_or_else(
        || "Its default is used.".to_string(),
        |default_value| format!("Falling back to default {default_value}."),
    );
    ConfigWarning {
        key: name.to_string(),
        message: format!(
            "Invalid environment variable {name}=\"{raw}\" ({reason}). {instead} Set {name}=true or {name}=false."
        ),
    }
}

/// A warning for each switch of the list `env` sets to a value OneUptime
/// cannot read, such as `yes` or `1`: the server says them as it starts.
pub fn switches_not_understood(env: &EnvSource) -> Vec<ConfigWarning> {
    settings_list()
        .iter()
        .filter(|setting| setting.kind == SettingType::Boolean && is_setting_read(&setting.name))
        .filter_map(|setting| {
            let raw = env.get(&setting.name)?;
            let is_read =
                read_setting_value(setting, Some(raw)).state != SettingValueState::Invalid;
            (!is_read).then(|| {
                let default_value = setting.default_value.as_deref();
                switch_not_understood(&setting.name, raw, setting.is_exact, default_value)
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both lists hold settings' names, each once, and no setting is in
    /// both: one the code reads again is out of the list of those it does
    /// not (`npm run generate-settings` writes them from the code).
    #[test]
    fn the_lists_hold_names_each_once_and_none_in_both() {
        let read: Vec<&str> = settings_read().collect();
        let not_read: Vec<SettingNotRead> = settings_not_read().collect();
        let is_name = |name: &str| {
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        };
        assert!(read.iter().all(|name| is_name(name)));
        assert!(not_read.iter().all(|setting| is_name(setting.name)));
        assert!(not_read.iter().all(|setting| !setting.why.is_empty()));
        let mut unique = read.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), read.len());
        assert!(not_read
            .iter()
            .all(|setting| !is_setting_read(setting.name)));
    }

    /// The settings every server reads are in the list of what it reads,
    /// and one it reads is never named as set and not read.
    #[test]
    fn the_server_reads_its_datastores_settings() {
        for name in [
            "DATABASE_HOST",
            "CLICKHOUSE_HOST",
            "HOST",
            "ENCRYPTION_SECRET",
        ] {
            assert!(is_setting_read(name), "{name}");
            assert!(setting_not_read(name).is_none(), "{name}");
        }
        let env = EnvSource::from_pairs([("DATABASE_HOST", "postgres")]);
        assert!(settings_set_and_not_read(&env).is_empty());
    }

    /// Each switch that is set to neither true nor false is named, with what is used instead.
    #[test]
    fn a_switch_set_to_yes_is_named_with_what_to_write() {
        let env = EnvSource::from_pairs([
            ("DISABLE_UPDATE_CHECK", "yes"),
            ("PROVISION_SSL", "TRUE"),
            ("DISABLE_TELEMETRY", " False "),
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", ""),
            ("HOST", "yes"),
        ]);
        let mut said = switches_not_understood(&env);
        said.sort_by(|one, other| one.key.cmp(&other.key));
        assert_eq!(
            said.iter().map(|warning| warning.message.as_str()).collect::<Vec<_>>(),
            [
                "Invalid environment variable DISABLE_UPDATE_CHECK=\"yes\" (expected true or false). Falling back to default false. Set DISABLE_UPDATE_CHECK=true or DISABLE_UPDATE_CHECK=false.",
                "Invalid environment variable PROVISION_SSL=\"TRUE\" (expected true or false, exactly as written). Falling back to default false. Set PROVISION_SSL=true or PROVISION_SSL=false.",
            ]
        );
    }

    /// A setting nothing reads is named when it is set, with why and what
    /// to do; an empty one, as Docker Compose hands a setting config.env
    /// leaves out, is not.
    #[test]
    fn a_set_setting_nothing_reads_is_named() {
        let setting = SettingNotRead {
            name: "FLUENT_LOGS_CONCURRENCY",
            why: "Nothing in OneUptime read it.",
            last_shipped_in: Some("18.4.0"),
            shipped: "",
        };
        assert_eq!(setting_not_read(setting.name), Some(setting));
        let env = EnvSource::from_pairs([
            ("FLUENT_LOGS_CONCURRENCY", "100"),
            ("DATABASE_HOST", "postgres"),
        ]);
        let warnings = settings_set_and_not_read(&env);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].key, "FLUENT_LOGS_CONCURRENCY");
        assert_eq!(
            warnings[0].message,
            "FLUENT_LOGS_CONCURRENCY is set, and OneUptime does not read it: Nothing in OneUptime read it. Remove it from config.env, or from the Helm chart's values and extraEnv."
        );
        let empty = EnvSource::from_pairs([("FLUENT_LOGS_CONCURRENCY", " ")]);
        assert!(settings_set_and_not_read(&empty).is_empty());
    }

    /// How many batches a project could have waiting in the telemetry queue
    /// (#17625): a number of one's own is named, with the rule that took its
    /// place, and the one every release shipped is not.
    #[test]
    fn a_projects_queue_limit_of_ones_own_is_named_and_the_shipped_one_is_not() {
        let said = |limit: &str| {
            settings_set_and_not_read(&EnvSource::from_pairs([(
                "TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT",
                limit,
            )]))
        };
        let own = said("25000");
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].key, "TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT");
        assert_eq!(
            own[0].message,
            "TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT is set, and OneUptime does not read it: Telemetry waits in a buffer on the disk of the server that took it, not in a queue: once that buffer is half full, OneUptime refuses a project that holds half of it, so there is no number of batches to set. Remove it from config.env, or from the Helm chart's values and extraEnv."
        );
        assert!(said("10000").is_empty());
    }

    /// None of OneUptime's services has a profiler (#19586): the switch for one is named while it
    /// is on, under the name a service is given and under config.env's, and not at the value every
    /// release shipped.
    #[test]
    fn a_switch_for_profiles_that_is_on_is_named_and_the_shipped_value_is_not() {
        for name in [
            "ENABLE_PROFILING",
            "ENABLE_PROFILING_FOR_APP",
            "ENABLE_PROFILING_FOR_PROBE",
            "ENABLE_PROFILING_FOR_RUNNER",
        ] {
            assert!(!is_setting_read(name), "{name}");
            let said =
                |value: &str| settings_set_and_not_read(&EnvSource::from_pairs([(name, value)]));
            let on = said("true");
            assert_eq!(on.len(), 1, "{name}");
            assert_eq!(on[0].key, name);
            assert_eq!(
                on[0].message,
                format!("{name} is set, and OneUptime does not read it: OneUptime's services have no profiler, so there is nothing to turn on. Remove it from config.env, or from the Helm chart's values and extraEnv.")
            );
            assert!(said("false").is_empty(), "{name}");
        }
    }

    /// A setting the list gives no why for still says why it does nothing.
    #[test]
    fn a_setting_without_why_says_nothing_reads_it() {
        let setting = SettingNotRead {
            name: "SOME_SETTING",
            why: "",
            last_shipped_in: None,
            shipped: "",
        };
        assert!(describe_setting_not_read(&setting)
            .contains("Nothing in this release of OneUptime reads it."));
    }

    /// A setting the list still holds is set only by a value of the
    /// install's own: config.env and the chart hold the values a release
    /// ships without anyone choosing them.
    #[test]
    fn a_value_a_release_ships_sets_nothing() {
        let setting = SettingNotRead {
            name: "SOME_SETTING",
            why: "",
            last_shipped_in: None,
            shipped: "10\tfalse",
        };
        assert_eq!(
            setting.shipped_values().collect::<Vec<_>>(),
            ["10", "false"]
        );
        assert!(!setting.is_set_by(" 10 "));
        assert!(!setting.is_set_by("false"));
        assert!(!setting.is_set_by(""));
        assert!(setting.is_set_by("20"));
        let listed = settings_not_read().find(|setting| setting.last_shipped_in.is_none());
        if let Some(listed) = listed {
            if let Some(value) = listed.shipped_values().next() {
                let env = EnvSource::from_pairs([(listed.name, value)]);
                assert!(settings_set_and_not_read(&env).is_empty());
            }
        }
    }
}
