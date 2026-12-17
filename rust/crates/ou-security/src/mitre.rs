//! MITRE ATT&CK ids, as Node's `Types/SecurityEvent/MitreAttack.ts` (ATT&CK v20) knows them:
//! the tactics, the parent techniques, the tactics' short names Sigma tags use and the
//! techniques v19 revoked. Generated from Node's table; change both together.

/// The tactics, in matrix order.
pub const MITRE_TACTIC_IDS: &[&str] = &[
    "TA0043", "TA0042", "TA0001", "TA0002", "TA0003", "TA0004", "TA0005", "TA0112", "TA0006",
    "TA0007", "TA0008", "TA0009", "TA0011", "TA0010", "TA0040",
];

/// Every parent technique, sorted.
pub const MITRE_TECHNIQUE_IDS: &[&str] = &[
    "T1001", "T1003", "T1005", "T1006", "T1007", "T1008", "T1010", "T1011", "T1012", "T1014",
    "T1016", "T1018", "T1020", "T1021", "T1025", "T1027", "T1029", "T1030", "T1033", "T1036",
    "T1037", "T1039", "T1040", "T1041", "T1046", "T1047", "T1048", "T1049", "T1052", "T1053",
    "T1055", "T1056", "T1057", "T1059", "T1068", "T1069", "T1070", "T1071", "T1072", "T1074",
    "T1078", "T1080", "T1082", "T1083", "T1087", "T1090", "T1091", "T1092", "T1095", "T1098",
    "T1102", "T1104", "T1105", "T1106", "T1110", "T1111", "T1112", "T1113", "T1114", "T1115",
    "T1119", "T1120", "T1123", "T1124", "T1125", "T1127", "T1129", "T1132", "T1133", "T1134",
    "T1135", "T1136", "T1137", "T1140", "T1176", "T1185", "T1187", "T1189", "T1190", "T1195",
    "T1197", "T1199", "T1200", "T1201", "T1202", "T1203", "T1204", "T1205", "T1207", "T1210",
    "T1211", "T1212", "T1213", "T1216", "T1217", "T1218", "T1219", "T1220", "T1221", "T1222",
    "T1480", "T1482", "T1484", "T1485", "T1486", "T1489", "T1490", "T1491", "T1495", "T1496",
    "T1497", "T1498", "T1499", "T1505", "T1518", "T1525", "T1526", "T1528", "T1529", "T1530",
    "T1531", "T1534", "T1535", "T1537", "T1538", "T1539", "T1542", "T1543", "T1546", "T1547",
    "T1548", "T1550", "T1552", "T1553", "T1554", "T1555", "T1556", "T1557", "T1558", "T1559",
    "T1560", "T1561", "T1563", "T1564", "T1565", "T1566", "T1567", "T1568", "T1569", "T1570",
    "T1571", "T1572", "T1573", "T1574", "T1578", "T1580", "T1583", "T1584", "T1585", "T1586",
    "T1587", "T1588", "T1589", "T1590", "T1591", "T1592", "T1593", "T1594", "T1595", "T1596",
    "T1597", "T1598", "T1599", "T1600", "T1601", "T1602", "T1606", "T1608", "T1609", "T1610",
    "T1611", "T1612", "T1613", "T1614", "T1615", "T1619", "T1620", "T1621", "T1622", "T1647",
    "T1648", "T1649", "T1650", "T1651", "T1652", "T1653", "T1654", "T1657", "T1659", "T1665",
    "T1666", "T1667", "T1668", "T1669", "T1671", "T1673", "T1674", "T1675", "T1677", "T1678",
    "T1679", "T1680", "T1681", "T1682", "T1683", "T1684", "T1685", "T1686", "T1687", "T1688",
    "T1689", "T1690", "T1696", "T1697", "T1698", "T1699", "T1700",
];

/// The tactics' names, as ATT&CK v20 calls them (`MITRE_TACTICS`).
pub const MITRE_TACTIC_NAMES: &[(&str, &str)] = &[
    ("TA0043", "Reconnaissance"),
    ("TA0042", "Resource Development"),
    ("TA0001", "Initial Access"),
    ("TA0002", "Execution"),
    ("TA0003", "Persistence"),
    ("TA0004", "Privilege Escalation"),
    ("TA0005", "Stealth"),
    ("TA0112", "Defense Impairment"),
    ("TA0006", "Credential Access"),
    ("TA0007", "Discovery"),
    ("TA0008", "Lateral Movement"),
    ("TA0009", "Collection"),
    ("TA0011", "Command and Control"),
    ("TA0010", "Exfiltration"),
    ("TA0040", "Impact"),
];

/// A tactic as a message names it: "TA0006 Credential Access", or the id itself for one
/// ATT&CK does not know (`describeMitreId`). A case's tactics list holds tactic ids only (its
/// writes keep it so), so a technique id is written as its id.
pub fn describe_mitre_id(id: &str) -> String {
    let upper = id.trim().to_uppercase();
    MITRE_TACTIC_NAMES
        .iter()
        .find(|(tactic, _)| *tactic == upper)
        .map_or(upper.clone(), |(tactic, name)| format!("{tactic} {name}"))
}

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

/// The techniques v19 revoked, and what replaced them.
pub const MITRE_REVOKED_TECHNIQUES: &[(&str, &str)] = &[
    ("T1562", "T1685"),
    ("T1562.001", "T1685"),
    ("T1562.002", "T1685"),
    ("T1562.003", "T1690"),
    ("T1562.004", "T1686"),
    ("T1562.006", "T1685"),
    ("T1562.007", "T1686"),
    ("T1562.008", "T1685"),
    ("T1562.009", "T1688"),
    ("T1562.010", "T1689"),
    ("T1562.011", "T1685"),
    ("T1562.012", "T1685"),
];

/// The tactic id `value` names: an id (`ta0006`) or a short name in any spelling rules use
/// (`credential_access`, `credential-access`, `Credential Access`); `None` for anything else
/// (`resolveMitreTacticId`).
pub fn resolve_mitre_tactic_id(value: &str) -> Option<&'static str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let upper = trimmed.to_uppercase();
    if let Some(id) = MITRE_TACTIC_IDS.iter().find(|id| **id == upper) {
        return Some(id);
    }
    let mut key = String::with_capacity(trimmed.len());
    let mut in_gap = false;
    for ch in trimmed.to_lowercase().chars() {
        if ch.is_whitespace() || ch == '-' {
            if !in_gap {
                key.push('_');
            }
            in_gap = true;
        } else {
            key.push(ch);
            in_gap = false;
        }
    }
    MITRE_TACTIC_SHORT_NAMES
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, id)| *id)
}

/// The parent technique `value` counts toward, through the techniques v19 revoked; `None` for
/// what is not one (`resolveMitreTechniqueId`).
pub fn resolve_mitre_technique_id(value: &str) -> Option<&'static str> {
    let upper = value.trim().to_uppercase();
    if upper.is_empty() {
        return None;
    }
    let replaced = MITRE_REVOKED_TECHNIQUES
        .iter()
        .find(|(old, _)| *old == upper)
        .map_or(upper.as_str(), |(_, new)| *new);
    let parent = replaced.split('.').next().unwrap_or("");
    if let Some(id) = MITRE_TECHNIQUE_IDS.iter().find(|id| **id == parent) {
        return Some(id);
    }
    MITRE_REVOKED_TECHNIQUES
        .iter()
        .find(|(old, _)| *old == parent)
        .and_then(|(_, new)| MITRE_TECHNIQUE_IDS.iter().find(|id| *id == new))
        .copied()
}

/// Which list [`normalize_mitre_ids`] tidies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MitreIdKind {
    /// Tactic ids (`TA0006`).
    Tactic,
    /// Technique ids (`T1110`, `T1110.001`).
    Technique,
}

/// `values` as a case keeps its ATT&CK ids: upper case, known ones only, each once
/// (`SecurityCaseService.normalizeMitreIds`). A tactic is kept as its id; a technique as written,
/// when it counts toward a known technique.
pub fn normalize_mitre_ids(values: &[String], kind: MitreIdKind) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for value in values {
        let trimmed = value.trim().to_uppercase();
        if trimmed.is_empty() {
            continue;
        }
        let id = match kind {
            MitreIdKind::Tactic => resolve_mitre_tactic_id(&trimmed).map(str::to_string),
            MitreIdKind::Technique => resolve_mitre_technique_id(&trimmed).map(|_| trimmed),
        };
        if let Some(id) = id {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

/// A Sigma rule's tactics and techniques, from its `attack.*` tags (`SigmaRuleParser.extractMitre`).
pub fn extract_mitre_from_sigma_tags(tags: &[String]) -> (Vec<String>, Vec<String>) {
    let mut tactics: Vec<String> = Vec::new();
    let mut techniques: Vec<String> = Vec::new();
    for tag in tags {
        let normalized = tag.trim().to_lowercase();
        let Some(remainder) = normalized.strip_prefix("attack.") else {
            continue;
        };
        let original_remainder = tag.trim().get("attack.".len()..).unwrap_or(remainder);
        let is_tactic_id = remainder.len() == 6
            && remainder.starts_with("ta")
            && remainder[2..].chars().all(|c| c.is_ascii_digit());
        let tactic_id = if is_tactic_id {
            Some(remainder.to_uppercase())
        } else {
            resolve_mitre_tactic_id(original_remainder).map(str::to_string)
        };
        if let Some(id) = tactic_id {
            if !tactics.contains(&id) {
                tactics.push(id);
            }
        } else if is_technique_tag(remainder) {
            let technique = remainder.to_uppercase();
            if !techniques.contains(&technique) {
                techniques.push(technique);
            }
        }
    }
    (tactics, techniques)
}

/// `t1234` or `t1234.567` (`TECHNIQUE_TAG_REGEX`).
fn is_technique_tag(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        bytes
            .get(range)
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit))
    };
    match bytes.len() {
        5 => bytes[0] == b't' && digits(1..5),
        9 => bytes[0] == b't' && digits(1..5) && bytes[5] == b'.' && digits(6..9),
        _ => false,
    }
}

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
    fn tactics_are_read_by_id_and_by_any_spelling_of_their_short_name() {
        assert_eq!(resolve_mitre_tactic_id("ta0006"), Some("TA0006"));
        assert_eq!(resolve_mitre_tactic_id("credential_access"), Some("TA0006"));
        assert_eq!(resolve_mitre_tactic_id("Credential Access"), Some("TA0006"));
        assert_eq!(resolve_mitre_tactic_id("credential-access"), Some("TA0006"));
        assert_eq!(resolve_mitre_tactic_id("defense_evasion"), Some("TA0005"));
        assert_eq!(resolve_mitre_tactic_id("constructor"), None);
    }

    #[test]
    fn techniques_count_toward_their_parent_and_revoked_ones_toward_their_replacement() {
        assert_eq!(resolve_mitre_technique_id("t1110.001"), Some("T1110"));
        assert_eq!(resolve_mitre_technique_id("T1562.004"), Some("T1686"));
        assert_eq!(resolve_mitre_technique_id("T9999"), None);
        assert_eq!(
            normalize_mitre_ids(
                &["t1110.001".into(), "T1110.001".into(), "T9999".into()],
                MitreIdKind::Technique
            ),
            vec!["T1110.001".to_string()]
        );
        assert_eq!(
            normalize_mitre_ids(&["credential_access".into()], MitreIdKind::Tactic),
            vec!["TA0006".to_string()]
        );
    }

    #[test]
    fn sigma_tags_name_tactics_by_id_or_short_name_and_techniques_by_id() {
        let (tactics, techniques) = extract_mitre_from_sigma_tags(&[
            "attack.credential_access".into(),
            "attack.t1110".into(),
            "attack.t1110.003".into(),
            "attack.ta0001".into(),
            "cve.2021-44228".into(),
        ]);
        assert_eq!(tactics, vec!["TA0006".to_string(), "TA0001".to_string()]);
        assert_eq!(
            techniques,
            vec!["T1110".to_string(), "T1110.003".to_string()]
        );
    }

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
