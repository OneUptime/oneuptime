//! What the record of processing says of one store OneUptime declares, for its page (Node's
//! `DeclaredDataStores.describe` and `getRecordedPurposeAndRetention`, and
//! `DataSecurityAPI.getDeclaredStore`, #10398, at `9d77202ce4e`): what it holds and in which
//! columns, why OneUptime keeps it, for how long - the retention read now, so a change since the
//! store was declared is the one said - who can read it, and whether the team put its own purpose
//! or retention in OneUptime's place.

use super::declared_stores::{declared_store, DeclaredStore, Readers, RetentionBasis};
use super::kinds::kind;
use crate::security_event_rows::project_retention_days;
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_db_pg::DbError;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// Why OneUptime keeps them, in GDPR's own terms (`DECLARED_STORE_PURPOSE`).
pub const DECLARED_STORE_PURPOSE: &str = "Network and information security (GDPR Recital 49)";

/// What a store OneUptime does not declare answers (`getDeclaredStore`).
pub const NOT_DECLARED: &str = "OneUptime declares only its own security stores: this store is found by Data Security's scans.";

/// What a store the caller may not read answers: one they are not told of.
pub const STORE_NOT_FOUND: &str = "This data store could not be found.";

/// Keeps a figure on the line of its word (`NO_BREAK_SPACE`).
const NO_BREAK_SPACE: char = '\u{a0}';

/// OneUptime's retention as the record writes it, in the English an auditor files it under
/// (`getDeclaredRetentionText`): `15 days`, or for a vault `30 days after an address was last
/// seen`, the figure joined to its word by a no-break space.
pub fn retention_text(basis: RetentionBasis, retention_in_days: i64) -> String {
    let word = if retention_in_days == 1 {
        "day"
    } else {
        "days"
    };
    let days = format!("{retention_in_days}{NO_BREAK_SPACE}{word}");
    match basis {
        RetentionBasis::AddressVault => format!("{days} after an address was last seen"),
        RetentionBasis::UserVault => format!("{days} after a user was last seen"),
        RetentionBasis::SecurityEvents | RetentionBasis::NetworkFlows => days,
    }
}

/// Who can read a declared store (`getReadPermissions`): its table's read permissions, product
/// levels included, as every read of it is held to - none for a vault, which only Security
/// Events' scans read.
pub fn read_permissions(store: &DeclaredStore) -> &'static [&'static str] {
    if store.readers != Readers::Roles {
        return &[];
    }
    // The analytics model, by its class: its table's name carries a version.
    let model = match store.kind {
        kind::SECURITY_EVENTS => "SecurityEvent",
        kind::NETWORK_FLOWS => "NetworkFlow",
        _ => return &[],
    };
    ou_schema_ir::ch_tables()
        .iter()
        .find(|table| table.class_name == model)
        .map_or(&[], |table| table.read_permissions())
}

/// How many days the table keeps the project's data (`readRetentionInDays`): the flows' and the
/// vaults' own, or the project's retention for security events, read now.
async fn retention_in_days(
    pool: &PgPool,
    project_id: Uuid,
    basis: RetentionBasis,
) -> Result<i64, DbError> {
    match basis.fixed_days() {
        Some(days) => Ok(days),
        None => project_retention_days(pool, project_id)
            .await
            .map_err(DbError::Database),
    }
}

/// The team's own words in a store's `purpose` or `retention`, when it wrote any.
fn teams(written: Option<&str>) -> Option<&str> {
    written.map(str::trim).filter(|text| !text.is_empty())
}

/// What OneUptime declares of a store of `kind` (`describe`), with its Purpose and Retention as
/// the record says them - the team's, else OneUptime's (`getRecordedPurposeAndRetention`); `None`
/// for a store OneUptime does not declare.
pub async fn describe(
    pool: &PgPool,
    project_id: Uuid,
    kind: Option<&str>,
    purpose: Option<&str>,
    retention: Option<&str>,
) -> Result<Option<Value>, DbError> {
    let Some(store) = kind.and_then(declared_store) else {
        return Ok(None);
    };
    let days = retention_in_days(pool, project_id, store.retention_basis).await?;
    let text = retention_text(store.retention_basis, days);
    let permissions = read_permissions(store);
    let reader_names: Vec<&str> = permissions
        .iter()
        .map(|permission| ou_schema_ir::permission_title(permission).unwrap_or(permission))
        .collect();
    let data_type_names: Vec<&str> = store
        .data_type_ids
        .iter()
        .map(|id| built_in_data_type(id).map_or(*id, |info| info.name))
        .collect();
    Ok(Some(json!({
        "declared": {
            "kind": store.kind,
            "purpose": DECLARED_STORE_PURPOSE,
            "retentionInDays": days,
            "retentionBasis": store.retention_basis.as_str(),
            "retentionText": text,
            "isPurposeTheTeams": teams(purpose).is_some(),
            "isRetentionTheTeams": teams(retention).is_some(),
            "readers": store.readers.as_str(),
            "readPermissions": permissions,
            "readerNames": reader_names,
            "dataTypeNames": data_type_names,
            "fields": store.fields,
        },
        "purpose": teams(purpose).unwrap_or(DECLARED_STORE_PURPOSE),
        "retention": teams(retention).map_or(text.clone(), str::to_string),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retention_is_said_as_an_auditor_files_it_its_figure_kept_on_its_word_s_line() {
        assert_eq!(
            retention_text(RetentionBasis::SecurityEvents, 15),
            "15\u{a0}days"
        );
        assert_eq!(
            retention_text(RetentionBasis::NetworkFlows, 1),
            "1\u{a0}day"
        );
        assert_eq!(
            retention_text(RetentionBasis::AddressVault, 30),
            "30\u{a0}days after an address was last seen"
        );
        assert_eq!(
            retention_text(RetentionBasis::UserVault, 30),
            "30\u{a0}days after a user was last seen"
        );
    }

    #[test]
    fn people_read_security_events_and_flows_by_their_tables_permissions_and_nobody_a_vault() {
        let of = |store_kind: &str| declared_store(store_kind).map(read_permissions);
        let events = of(kind::SECURITY_EVENTS).unwrap_or_default();
        assert!(events.contains(&"ReadSecurityEvent"), "{events:?}");
        assert!(events.contains(&"SecurityViewer"), "{events:?}");
        let flows = of(kind::NETWORK_FLOWS).unwrap_or_default();
        assert!(flows.contains(&"ReadNetworkDevice"), "{flows:?}");
        assert!(flows.contains(&"NetworkViewer"), "{flows:?}");
        assert_eq!(of(kind::SECURITY_ADDRESS_VAULT), Some(&[][..]));
        assert_eq!(of(kind::SECURITY_USER_VAULT), Some(&[][..]));
    }

    #[test]
    fn the_team_s_words_are_theirs_only_when_they_wrote_some() {
        assert_eq!(teams(Some("  Fraud prevention ")), Some("Fraud prevention"));
        assert_eq!(teams(Some("   ")), None);
        assert_eq!(teams(None), None);
    }
}
