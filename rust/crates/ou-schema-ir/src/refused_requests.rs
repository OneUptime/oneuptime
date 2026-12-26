//! The creates and deletes of a record that the server refuses whatever is sent, although the
//! table's permissions allow them: the record comes about, or goes, in another way. The API
//! reference leaves them out, and the OpenAPI description says what to do instead.

/// The tables whose records no request creates, each with the way in which one comes about.
const NOT_CREATED: [(&str, &str); 3] = [
    (
        "UserWebAuthn",
        "a security key or passkey is registered with the browser it is in",
    ),
    (
        "NetworkEndpoint",
        "an endpoint is listed once a network device or a network controller has seen it",
    ),
    (
        "RunbookExecution",
        "a run starts with its runbook, by POST /runbook/run/{runbookId} or with Run Now on the runbook",
    ),
];

/// The tables whose records no request deletes, each with the way in which one goes.
const NOT_DELETED: [(&str, &str); 1] = [(
    "SecurityBlockCloudWaf",
    "OneUptime takes its rules out of the WAF first, by POST /security-block-cloud-waf/{id}/remove or with Remove on the Blocklist page",
)];

/// How a record of `table` comes about, when the server refuses every create of one.
pub fn made_without_a_create(table: &str) -> Option<&'static str> {
    way_of(&NOT_CREATED, table)
}

/// How a record of `table` goes, when the server refuses every delete of one.
pub fn removed_without_a_delete(table: &str) -> Option<&'static str> {
    way_of(&NOT_DELETED, table)
}

fn way_of(refused: &[(&str, &'static str)], table: &str) -> Option<&'static str> {
    refused
        .iter()
        .find(|(name, _)| *name == table)
        .map(|&(_, way)| way)
}

#[cfg(test)]
mod tests {
    use super::{made_without_a_create, removed_without_a_delete, NOT_CREATED, NOT_DELETED};
    use crate::find_pg_table;

    #[test]
    fn a_refused_request_is_one_of_a_table_and_names_the_other_way() {
        for (table, way) in NOT_CREATED {
            assert!(find_pg_table(table).is_some(), "{table}");
            assert_eq!(made_without_a_create(table), Some(way));
        }
        for (table, way) in NOT_DELETED {
            assert!(find_pg_table(table).is_some(), "{table}");
            assert_eq!(removed_without_a_delete(table), Some(way));
        }
        assert_eq!(made_without_a_create("SecurityBlockCloudWaf"), None);
        assert_eq!(removed_without_a_delete("NetworkEndpoint"), None);
        assert_eq!(made_without_a_create("Monitor"), None);
    }
}
