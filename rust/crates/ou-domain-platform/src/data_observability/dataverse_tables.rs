//! The tables of a Dataverse environment named to watch beside its core business tables and its
//! own custom ones (Node's `DataverseWatchedTables.ts`, and the connection of `DataverseApi.ts`,
//! at `9d77202ce4e`).
//!
//! They are named in two places: on the database's Settings page, and in the connection string's
//! `tables`. The connection string holds a secret, so only its names are ever read for a page.

use crate::data_observability::engines::http::EngineError;
use ou_data_source_reader::dataverse::{
    parse_watched_tables, read_dataverse_connection, MAX_WATCHED_DATAVERSE_TABLES,
};
use serde_json::Value;

pub use ou_data_source_reader::dataverse::read_watched_dataverse_tables;

fn describe_invalid(invalid: &[String]) -> String {
    let quoted: Vec<String> = invalid
        .iter()
        .take(3)
        .map(|name| format!("\"{name}\""))
        .collect();
    let named = if invalid.len() > 3 {
        format!("{}, ...", quoted.join(", "))
    } else {
        quoted.join(", ")
    };
    if invalid.len() == 1 {
        format!("{named} is not a table's logical name. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.")
    } else {
        format!("{named} are not tables' logical names. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.")
    }
}

/// What a store keeps of the tables named, or why it cannot
/// (`normalizeWatchedDataverseTables`): none leaves only the default tables.
pub fn normalize_watched_dataverse_tables(
    value: Option<&Value>,
) -> Result<Option<Vec<String>>, String> {
    let (tables, invalid) = parse_watched_tables(value);
    if !invalid.is_empty() {
        return Err(describe_invalid(&invalid));
    }
    if tables.len() > MAX_WATCHED_DATAVERSE_TABLES {
        return Err(format!(
            "{} tables are named: name at most {MAX_WATCHED_DATAVERSE_TABLES}.",
            tables.len()
        ));
    }
    Ok((!tables.is_empty()).then_some(tables))
}

/// The tables a Dataverse connection string names to watch, in lower case, or why the connection
/// cannot be read. Nothing else of it leaves this function.
pub fn tables_named_in_connection(value: &str) -> Result<Vec<String>, String> {
    read_dataverse_connection(value)
        .map(|connection| connection.tables)
        .map_err(EngineError::into_message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CLIENT: &str = "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d";

    #[test]
    fn named_tables_are_kept_once_in_lower_case_and_refused_by_name() {
        assert_eq!(
            normalize_watched_dataverse_tables(Some(&json!("MSDYN_workorder, account;account\n"))),
            Ok(Some(vec![
                "msdyn_workorder".to_string(),
                "account".to_string()
            ]))
        );
        assert_eq!(
            normalize_watched_dataverse_tables(Some(&json!(" "))),
            Ok(None)
        );
        assert_eq!(
            normalize_watched_dataverse_tables(Some(&json!(["Work Orders"]))),
            Err("\"Work Orders\" is not a table's logical name. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.".to_string())
        );
        assert_eq!(
            normalize_watched_dataverse_tables(Some(&json!("a b, c d, e f, g h"))),
            Err("\"a b\", \"c d\", \"e f\", ... are not tables' logical names. Name each table by its logical name, as Power Apps shows it, such as msdyn_workorder.".to_string())
        );
        assert!(read_watched_dataverse_tables(Some(&Value::Null)).is_empty());
    }

    #[test]
    fn a_connection_says_only_the_tables_it_names() {
        let connection = format!(
            "AuthType=ClientSecret;Url=https://contoso.crm4.dynamics.com/;ClientId={CLIENT};ClientSecret='a;b=c';Tables=msdyn_workorder account"
        );
        assert_eq!(
            tables_named_in_connection(&connection),
            Ok(vec!["msdyn_workorder".to_string(), "account".to_string()])
        );
        let connection = json!({
            "environmentUrl": "contoso.crm.dynamics.com", "clientId": CLIENT,
            "clientSecret": "s", "tables": ["Account"], "sqlPort": 5558
        });
        assert_eq!(
            tables_named_in_connection(&connection.to_string()),
            Ok(vec!["account".to_string()])
        );
    }

    #[test]
    fn a_connection_that_cannot_be_read_says_why() {
        for (connection, why) in [
            ("".to_string(), "needs the environment's URL"),
            (
                "AuthType=OAuth;Url=https://contoso.crm.dynamics.com".to_string(),
                "use AuthType=ClientSecret, not oauth.",
            ),
            (
                format!("Url=https://contoso.example.com;ClientId={CLIENT};ClientSecret=s"),
                "needs the environment's URL",
            ),
            (
                "Url=https://contoso.crm.dynamics.com;ClientId=me;ClientSecret=s".to_string(),
                "needs the app's client ID and client secret",
            ),
            (
                format!("Url=https://contoso.crm.dynamics.com;ClientId={CLIENT};ClientSecret=s;SqlPort=22"),
                "port 1433 or 5558",
            ),
            (
                format!("Url=https://contoso.crm.dynamics.com;TenantId=-x-;ClientId={CLIENT};ClientSecret=s"),
                "tenantId must be",
            ),
        ] {
            let said = tables_named_in_connection(&connection).err().unwrap_or_default();
            assert!(said.contains(why), "{connection} said {said}");
        }
    }
}
