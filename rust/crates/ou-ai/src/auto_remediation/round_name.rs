//! The name an AI remediation round on a cluster or a resource carries (Node's
//! `Types/AutoRemediation/RemediationRoundName.ts`): 'AI remediation for cluster "prod-eu"',
//! 'AI remediation for Docker host "web-1" (round 2)'. The server writes it on the round
//! (`AutoRemediationSuggestion.ruleNameSnapshot`), and it is what is left to say the round was a
//! cluster's once the cluster is deleted.

/// What a cluster's round's name starts with.
pub const CLUSTER_ROUND_NAME_PREFIX: &str = "AI remediation for cluster";

/// What ends the name of every round after the first, before its number.
const ROUND_OPENING: &str = " (round ";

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
    use super::cluster_in_round_name;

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
