//! MITRE ATT&CK's tactics as the sources of security events name them (`MitreAttack.ts`, ATT&CK
//! v20): the matrix itself is `ou-domain-platform`'s `security_signals::mitre`.

/// The short names Sigma rules tag tactics with (`attack.credential_access`).
pub const MITRE_TACTIC_SHORT_NAMES: &[(&str, &str)] = &[
    ("reconnaissance", "TA0043"),
    ("resource_development", "TA0042"),
    ("initial_access", "TA0001"),
    ("execution", "TA0002"),
    ("persistence", "TA0003"),
    ("privilege_escalation", "TA0004"),
    ("stealth", "TA0005"),
    ("defense_evasion", "TA0005"),
    ("defense_impairment", "TA0112"),
    ("credential_access", "TA0006"),
    ("discovery", "TA0007"),
    ("lateral_movement", "TA0008"),
    ("collection", "TA0009"),
    ("command_and_control", "TA0011"),
    ("exfiltration", "TA0010"),
    ("impact", "TA0040"),
];

/// The letters a tactic's name is read by: `Command and Control` is `commandandcontrol`
/// (`getMitreTacticNameKey`).
pub fn tactic_name_key(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphabetic)
        .map(|letter| letter.to_ascii_lowercase())
        .collect()
}

/// The id of the tactic a source names in words, whatever the case and whatever is between them:
/// `Initial Access`, `InitialAccess`, `INITIAL-ACCESS` (`findMitreTacticIdByName`); `None` for any
/// other words.
pub fn find_mitre_tactic_id_by_name(name: &str) -> Option<&'static str> {
    let key = tactic_name_key(name);
    MITRE_TACTIC_SHORT_NAMES
        .iter()
        .find(|(short_name, _)| tactic_name_key(short_name) == key)
        .map(|(_, id)| *id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tactic_is_known_by_its_letters() {
        for (name, id) in [
            ("Initial Access", Some("TA0001")),
            ("InitialAccess", Some("TA0001")),
            ("INITIAL-ACCESS", Some("TA0001")),
            ("CommandAndControl", Some("TA0011")),
            // What sources wrote before v19.
            ("DefenseEvasion", Some("TA0005")),
            ("Malware", None),
            ("constructor", None),
            ("", None),
        ] {
            assert_eq!(find_mitre_tactic_id_by_name(name), id, "{name}");
        }
    }
}
