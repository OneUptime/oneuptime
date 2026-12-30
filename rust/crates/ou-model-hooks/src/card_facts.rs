//! What a record's Created card shows, named so that two things that say it can be told to be the
//! same (Node's `WorkspaceCreatedCardFacts`): a message that waited for the card is not posted in
//! a channel whose card says what it says.

/// "Kind:id", ids in lower case, so a fact reads the same however its ids were written.
fn fact(kind: &str, ids: &[&str]) -> String {
    ids.iter().fold(kind.to_string(), |fact, id| {
        format!("{fact}:{}", id.to_lowercase())
    })
}

/// A person owns the record.
pub fn owner_user(user_id: &str) -> String {
    fact("OwnerUser", &[user_id])
}

/// A team owns the record.
pub fn owner_team(team_id: &str) -> String {
    fact("OwnerTeam", &[team_id])
}

/// A person holds a role on the incident.
pub fn role(role_id: &str, user_id: &str) -> String {
    fact("Role", &[role_id, user_id])
}

/// An alert is linked to the incident.
pub fn linked_alert(alert_id: &str) -> String {
    fact("LinkedAlert", &[alert_id])
}

/// An alert incident rule declared the incident.
pub fn alert_incident_rule(rule_id: &str) -> String {
    fact("AlertIncidentRule", &[rule_id])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fact_reads_the_same_however_its_ids_were_written() {
        assert_eq!(owner_team("AB-1"), owner_team("ab-1"));
        assert_eq!(role("R", "U"), "Role:r:u");
        assert_ne!(owner_team("a"), owner_user("a"));
    }
}
