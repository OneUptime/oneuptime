//! Which config a host runs (Node's `HostCollectorConfigResolution`), the one rule the server
//! answers a host by and the Dashboard shows which hosts a config reaches by:
//!
//! 1. A config picked for the host on its own page wins.
//! 2. Otherwise the first Collector Config in the list (the order people drag them into)
//!    that is for the host's system and, when it names labels, for a host with at least one
//!    of them.
//! 3. Otherwise OneUptime's default for the host's system.
//!
//! A host whose system is not known yet only gets configs for any system.

use super::HostCollectorOsType;

/// A Collector Config as the choice reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigCandidate {
    /// Its id.
    pub id: String,
    /// The system it is for; `None` for a value OneUptime does not know, which no host is on
    /// (the config still runs on a host it is picked for).
    pub os_type: Option<HostCollectorOsType>,
    /// The labels it is for. Empty: every host of its system.
    pub label_ids: Vec<String>,
    /// Its place in the list, lower first; `None` comes after every config that has one.
    pub order: Option<i64>,
}

/// A host as the choice reads it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConfigTarget {
    /// Its system, when known.
    pub os_type: Option<HostCollectorOsType>,
    /// Its labels.
    pub label_ids: Vec<String>,
    /// The config picked for this host on its own page, if any.
    pub pinned_config_id: Option<String>,
}

/// Why a host runs the config it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigChoiceReason {
    /// Picked for this host on its page.
    Pinned,
    /// The first config in the list that applies to the host.
    Matched,
    /// No config applies: OneUptime's default for the host's system.
    Default,
}

/// The config a host runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigChoice {
    /// The config, or `None` for OneUptime's default.
    pub config_id: Option<String>,
    /// Why.
    pub reason: ConfigChoiceReason,
}

/// Whether a config is for this host, before its place in the list counts.
pub fn does_config_apply(candidate: &ConfigCandidate, target: &ConfigTarget) -> bool {
    let is_for_system = candidate.os_type == Some(HostCollectorOsType::Any)
        || (target.os_type.is_some() && candidate.os_type == target.os_type);
    if !is_for_system {
        return false;
    }
    candidate.label_ids.is_empty()
        || candidate
            .label_ids
            .iter()
            .any(|label| target.label_ids.contains(label))
}

/// The candidates in list order: by place, those without one last; equal places keep the
/// order they came in (the list's own order, the older first).
pub fn sort_config_candidates(candidates: &[ConfigCandidate]) -> Vec<&ConfigCandidate> {
    let mut sorted: Vec<&ConfigCandidate> = candidates.iter().collect();
    // A stable sort: ties keep the order they came in.
    sorted.sort_by(|a, b| match (a.order, b.order) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    sorted
}

/// The config a host runs (`chooseHostCollectorConfig`).
pub fn choose_host_collector_config(
    candidates: &[ConfigCandidate],
    target: &ConfigTarget,
) -> ConfigChoice {
    if let Some(pinned) = target.pinned_config_id.as_deref() {
        if candidates.iter().any(|candidate| candidate.id == pinned) {
            return ConfigChoice {
                config_id: Some(pinned.to_string()),
                reason: ConfigChoiceReason::Pinned,
            };
        }
    }
    match sort_config_candidates(candidates)
        .into_iter()
        .find(|candidate| does_config_apply(candidate, target))
    {
        Some(matched) => ConfigChoice {
            config_id: Some(matched.id.clone()),
            reason: ConfigChoiceReason::Matched,
        },
        None => ConfigChoice {
            config_id: None,
            reason: ConfigChoiceReason::Default,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(
        id: &str,
        os: HostCollectorOsType,
        labels: &[&str],
        order: Option<i64>,
    ) -> ConfigCandidate {
        ConfigCandidate {
            id: id.to_string(),
            os_type: Some(os),
            label_ids: labels.iter().map(|l| l.to_string()).collect(),
            order,
        }
    }

    fn linux_host(labels: &[&str]) -> ConfigTarget {
        ConfigTarget {
            os_type: Some(HostCollectorOsType::Linux),
            label_ids: labels.iter().map(|l| l.to_string()).collect(),
            pinned_config_id: None,
        }
    }

    #[test]
    fn the_first_config_by_order_for_the_system_and_labels_wins() {
        let configs = vec![
            candidate("windows", HostCollectorOsType::Windows, &[], Some(1)),
            candidate("prod-only", HostCollectorOsType::Linux, &["prod"], Some(2)),
            candidate("linux", HostCollectorOsType::Linux, &[], Some(3)),
            candidate("any", HostCollectorOsType::Any, &[], Some(4)),
        ];
        let staging = choose_host_collector_config(&configs, &linux_host(&["staging"]));
        assert_eq!(staging.config_id.as_deref(), Some("linux"));
        assert_eq!(staging.reason, ConfigChoiceReason::Matched);
        let prod = choose_host_collector_config(&configs, &linux_host(&["prod", "x"]));
        assert_eq!(prod.config_id.as_deref(), Some("prod-only"));
        let mac = choose_host_collector_config(
            &configs,
            &ConfigTarget {
                os_type: Some(HostCollectorOsType::MacOS),
                ..ConfigTarget::default()
            },
        );
        assert_eq!(mac.config_id.as_deref(), Some("any"));
    }

    #[test]
    fn a_host_whose_system_is_not_known_gets_only_configs_for_any_system() {
        let configs = vec![candidate("linux", HostCollectorOsType::Linux, &[], Some(1))];
        let unknown = choose_host_collector_config(&configs, &ConfigTarget::default());
        assert_eq!(unknown.config_id, None);
        assert_eq!(unknown.reason, ConfigChoiceReason::Default);
    }

    #[test]
    fn a_config_for_a_system_no_host_is_on_applies_only_where_it_is_picked() {
        let mut configs = vec![candidate("odd", HostCollectorOsType::Linux, &[], Some(1))];
        configs[0].os_type = None;
        assert_eq!(
            choose_host_collector_config(&configs, &linux_host(&[])).config_id,
            None
        );
        let mut target = linux_host(&[]);
        target.pinned_config_id = Some("odd".to_string());
        assert_eq!(
            choose_host_collector_config(&configs, &target)
                .config_id
                .as_deref(),
            Some("odd")
        );
    }

    #[test]
    fn a_pinned_config_wins_while_it_exists() {
        let configs = vec![
            candidate("linux", HostCollectorOsType::Linux, &[], Some(1)),
            candidate("windows", HostCollectorOsType::Windows, &[], Some(2)),
        ];
        let mut target = linux_host(&[]);
        target.pinned_config_id = Some("windows".to_string());
        let pinned = choose_host_collector_config(&configs, &target);
        assert_eq!(pinned.config_id.as_deref(), Some("windows"));
        assert_eq!(pinned.reason, ConfigChoiceReason::Pinned);
        target.pinned_config_id = Some("deleted".to_string());
        let fallback = choose_host_collector_config(&configs, &target);
        assert_eq!(fallback.config_id.as_deref(), Some("linux"));
        assert_eq!(fallback.reason, ConfigChoiceReason::Matched);
    }

    #[test]
    fn configs_without_a_place_come_last_and_ties_keep_their_order() {
        let configs = vec![
            candidate("unplaced", HostCollectorOsType::Linux, &[], None),
            candidate("older", HostCollectorOsType::Linux, &[], Some(5)),
            candidate("newer", HostCollectorOsType::Linux, &[], Some(5)),
            candidate("first", HostCollectorOsType::Linux, &[], Some(-1)),
        ];
        let order: Vec<&str> = sort_config_candidates(&configs)
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(order, vec!["first", "older", "newer", "unplaced"]);
    }
}
