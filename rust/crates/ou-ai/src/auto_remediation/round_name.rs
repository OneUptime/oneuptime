//! The name an AI remediation round on a cluster or a resource carries (Node's
//! `Types/AutoRemediation/RemediationRoundName.ts`): 'AI remediation for cluster "prod-eu"',
//! 'AI remediation for Docker host "web-1" (round 2)'. The server writes it on the round
//! (`AutoRemediationSuggestion.ruleNameSnapshot`), and it is what is left to say the round was a
//! cluster's once the cluster is deleted.

use super::resource_type::AiResourceType;

/// What a cluster's round's name starts with.
pub const CLUSTER_ROUND_NAME_PREFIX: &str = "AI remediation for cluster";

/// What ends the name of every round after the first, before its number.
const ROUND_OPENING: &str = " (round ";

/// The most characters of a name the round keeps.
const MAX_NAME_CHARS: usize = 100;

/// ` (round N)` after a name, for every round after the first.
fn round_suffix(round: u32) -> String {
    if round > 1 {
        format!(" (round {round})")
    } else {
        String::new()
    }
}

/// The name of the `round`th round on `target`. Of one that is too long, the target's name is
/// shortened: the round is told by the number that ends it.
fn round_name(prefix: &str, target: &str, round: u32) -> String {
    let suffix = round_suffix(round);
    let taken = prefix.chars().count() + " \"\"".len() + suffix.chars().count();
    let room = MAX_NAME_CHARS.saturating_sub(taken);
    if target.chars().count() <= room {
        return format!("{prefix} \"{target}\"{suffix}");
    }
    let shortened: String = target.chars().take(room.saturating_sub(1)).collect();
    format!("{prefix} \"{shortened}…\"{suffix}")
}

/// The name a cluster-level round carries (`getClusterRoundNameSnapshot`).
pub fn cluster_round_name_snapshot(cluster_name: &str, round: u32) -> String {
    round_name(CLUSTER_ROUND_NAME_PREFIX, cluster_name, round)
}

/// The name a resource-level round carries (`getResourceRoundNameSnapshot`).
pub fn resource_round_name_snapshot(
    resource_type: AiResourceType,
    resource_name: &str,
    round: u32,
) -> String {
    let prefix = format!("AI remediation for {}", resource_type.noun());
    round_name(&prefix, resource_name, round)
}

/// The round number carried by a cluster or resource round name, or 1 if unnamed / round 1
/// (`parseResourceRoundNumber`).
pub fn parse_round_number(name: Option<&str>) -> u32 {
    let Some(name) = name else {
        return 1;
    };
    let Some(inner) = name.strip_suffix(')') else {
        return 1;
    };
    let digits = inner.len() - inner.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (opening, number) = inner.split_at(inner.len() - digits);
    match opening.strip_suffix(ROUND_OPENING) {
        Some(named) if !number.is_empty() && named.ends_with('"') => {
            number.parse::<u32>().ok().filter(|n| *n >= 1).unwrap_or(1)
        }
        _ => 1,
    }
}

/// The cluster's name inside a cluster round's name, or none when `name` is not one's
/// (`parseClusterRoundNameSnapshot`). A rule can be named like a cluster's round, so it is only
/// trusted on a row with neither a rule nor a cluster left.
pub fn cluster_in_round_name(name: &str) -> Option<&str> {
    let rest = name
        .strip_prefix(CLUSTER_ROUND_NAME_PREFIX)?
        .strip_prefix(" \"")?;
    let named = without_round(rest).strip_suffix('"')?;
    // JavaScript's `.` takes every character but a line's end.
    (!named.contains(['\n', '\r', '\u{2028}', '\u{2029}'])).then_some(named)
}

/// `name` without the ` (round N)` that ends every round after the first.
fn without_round(name: &str) -> &str {
    let Some(inner) = name.strip_suffix(')') else {
        return name;
    };
    let digits = inner.len() - inner.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (opening, number) = inner.split_at(inner.len() - digits);
    match opening.strip_suffix(ROUND_OPENING) {
        Some(named) if !number.is_empty() && named.ends_with('"') => named,
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::super::resource_type::AiResourceType;
    use super::{
        cluster_in_round_name, cluster_round_name_snapshot, parse_round_number,
        resource_round_name_snapshot,
    };

    #[test]
    fn round_snapshots_and_parse_round_number_cover_all_cases() {
        assert_eq!(
            cluster_round_name_snapshot("prod", 1),
            "AI remediation for cluster \"prod\""
        );
        assert_eq!(
            cluster_round_name_snapshot("prod", 3),
            "AI remediation for cluster \"prod\" (round 3)"
        );
        assert!(
            resource_round_name_snapshot(AiResourceType::Host, "web-1", 2).contains("(round 2)")
        );
        assert_eq!(parse_round_number(None), 1);
        assert_eq!(
            parse_round_number(Some("AI remediation for cluster \"prod\"")),
            1
        );
        assert_eq!(
            parse_round_number(Some("AI remediation for cluster \"prod\" (round 4)")),
            4
        );
        assert_eq!(
            parse_round_number(Some("AI remediation for cluster \"prod\" (round 0)")),
            1
        );
        assert_eq!(
            parse_round_number(Some("AI remediation for cluster \"prod\" (round )")),
            1
        );
        assert_eq!(parse_round_number(Some("unrelated (round 2)")), 1);
    }

    #[test]
    fn a_long_name_is_shortened_and_the_round_keeps_its_number() {
        let arn = format!(
            "arn:aws:eks:eu-central-1:000000000000:cluster/{}",
            "é".repeat(80)
        );
        let names = [
            cluster_round_name_snapshot(&arn, 2),
            resource_round_name_snapshot(AiResourceType::DockerHost, &arn, 2),
        ];
        for name in names {
            assert_eq!(name.chars().count(), 100, "{name}");
            assert!(name.ends_with("…\" (round 2)"), "{name}");
            assert_eq!(parse_round_number(Some(&name)), 2);
        }
        let first = cluster_round_name_snapshot(&arn, 1);
        assert_eq!(first.chars().count(), 100);
        assert!(cluster_in_round_name(&first).is_some_and(|name| name.ends_with('…')));
        // One that just fits stays whole.
        let fits = "c".repeat(100 - "AI remediation for cluster \"\"".len());
        assert_eq!(
            cluster_in_round_name(&cluster_round_name_snapshot(&fits, 1)),
            Some(fits.as_str())
        );
    }

    #[test]
    fn a_cluster_round_is_read_by_its_name() {
        assert_eq!(
            cluster_in_round_name("AI remediation for cluster \"prod-eu-west-1\""),
            Some("prod-eu-west-1")
        );
        assert_eq!(
            cluster_in_round_name("AI remediation for cluster \"prod\" (round 12)"),
            Some("prod")
        );
        // A cluster named with a quote, or like a round, keeps its name whole.
        assert_eq!(
            cluster_in_round_name("AI remediation for cluster \"the \"big\" one (round 2)\""),
            Some("the \"big\" one (round 2)")
        );
        assert_eq!(
            cluster_in_round_name("AI remediation for cluster \"\""),
            Some("")
        );
    }

    #[test]
    fn any_other_name_is_not_a_cluster_round() {
        for name in [
            "",
            "Restart the API",
            "AI remediation for Docker host \"web-1\"",
            "AI remediation for cluster prod",
            "AI remediation for cluster \"prod",
            "AI remediation for cluster \"prod\" (round )",
            "AI remediation for cluster \"prod\" (round two)",
            "AI remediation for cluster \"pr\nod\"",
            "My AI remediation for cluster \"prod\"",
        ] {
            assert_eq!(cluster_in_round_name(name), None, "{name}");
        }
    }
}
