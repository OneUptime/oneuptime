//! The environment variable of a probe that holds a database's connection string: which names a
//! probe reads one from. Whoever connects a database is asked for one of these.

use crate::js::utf16_prefix;

const LONGEST_NAME: usize = 64;

/// How the names of what else a probe's environment holds begin: its own settings, its system's
/// and a cloud provider's.
const OTHER_SETTINGS: &[&str] = &[
    "PROBE_",
    "ONEUPTIME_",
    "REGISTER_PROBE_",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "SSL_CERT_",
    "RUST_",
    "NODE_",
    "AWS_",
    "AZURE_",
    "GCP_",
    "GOOGLE_",
    "KUBERNETES_",
    "LD_",
];

/// Which names a probe reads, for whoever has to give another one.
pub const NAMES_A_PROBE_READS: &str = "upper-case letters, digits and underscores, not a setting such as PATH, and not starting with AWS_, AZURE_, GCP_, GOOGLE_, KUBERNETES_, NODE_, ONEUPTIME_ or PROBE_.";

/// Whether a probe reads a connection string from its environment variable `name`
/// (`isValidProbeConnectionVariable`): a shell variable's name in upper case that is not one of
/// the other settings in its environment.
pub fn is_valid_probe_connection_variable(name: &str) -> bool {
    is_a_name(name) && name != "PATH" && !OTHER_SETTINGS.iter().any(|start| name.starts_with(start))
}

/// Whether a probe of the Node release reads a connection string from `name`. A database that was
/// connected then may name a variable that later probes do not read.
pub fn is_read_by_earlier_probes(name: &str) -> bool {
    is_a_name(name)
        && !name.starts_with("PROBE_")
        && !matches!(name, "REGISTER_PROBE_KEY" | "ONEUPTIME_SECRET")
}

fn is_a_name(name: &str) -> bool {
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|c| c.is_ascii_uppercase() || c == '_')
        && characters.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && name.len() <= LONGEST_NAME
}

/// Why a database is not read whose connection string is in the variable `name`.
pub fn why_a_variable_is_not_read(name: &str) -> String {
    format!(
        "The probe does not read the environment variable \"{}\": name one of {NAMES_A_PROBE_READS}",
        utf16_prefix(name, LONGEST_NAME)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probes_own_settings_never_hold_a_connection_string() {
        for name in ["ORDERS_DB", "_DB1"] {
            assert!(is_valid_probe_connection_variable(name), "{name}");
            assert!(is_read_by_earlier_probes(name), "{name}");
        }
        let too_long = "A".repeat(65);
        for name in [
            "orders",
            "1DB",
            "",
            "PROBE_KEY",
            "ONEUPTIME_SECRET",
            "REGISTER_PROBE_KEY",
            "A-B",
            &too_long,
        ] {
            assert!(!is_valid_probe_connection_variable(name), "{name}");
            assert!(!is_read_by_earlier_probes(name), "{name}");
        }
    }

    #[test]
    fn the_reason_names_the_settings_a_probe_does_not_read() {
        assert!(!is_valid_probe_connection_variable("PATH"));
        for start in [
            "AWS_",
            "AZURE_",
            "GCP_",
            "GOOGLE_",
            "KUBERNETES_",
            "NODE_",
            "ONEUPTIME_",
            "PROBE_",
        ] {
            let name = format!("{start}ORDERS_DB");
            assert!(!is_valid_probe_connection_variable(&name), "{name}");
            let why = why_a_variable_is_not_read(&name);
            assert!(why.contains(&format!("\"{name}\"")), "{why}");
            assert_eq!(why.matches(start).count(), 2, "{why}");
        }
        // A stored reason has room for 300 characters.
        let longest = why_a_variable_is_not_read(&"a".repeat(80));
        assert!(longest.len() <= 300, "{longest}");
        assert!(longest.ends_with("or PROBE_."), "{longest}");
    }
}
