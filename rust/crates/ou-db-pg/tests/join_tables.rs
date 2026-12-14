//! Every many-to-many join table declared in `ou-schema-ir` resolves to valid, distinct source
//! and target foreign-key columns via `join_table_columns`, including irregular acronym overrides.

use ou_db_pg::{find_relation, find_table, join_table_columns};
use ou_schema_ir::pg_tables;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn every_join_table_in_schema_ir_resolves_join_columns() -> TestResult {
    let mut join_table_count = 0usize;

    for table in pg_tables() {
        for relation in table.relations() {
            let Some(join_table) = relation.join_table else {
                continue;
            };
            join_table_count += 1;

            let label = format!(
                "{}.{} ({join_table})",
                table.table_name, relation.property_name
            );
            let looked_up_table = find_table(table.table_name).ok_or(label.clone())?;
            let looked_up_relation =
                find_relation(looked_up_table, relation.property_name).ok_or(label.clone())?;
            assert_eq!(looked_up_relation.join_table, Some(join_table), "{label}");

            let (src_col, dst_col) = join_table_columns(looked_up_table, looked_up_relation);
            assert!(!src_col.is_empty(), "{label}: empty source column");
            assert!(!dst_col.is_empty(), "{label}: empty target column");
            assert!(src_col.ends_with("Id"), "{label}: unexpected src {src_col}");
            assert!(dst_col.ends_with("Id"), "{label}: unexpected dst {dst_col}");
        }
    }

    assert_eq!(join_table_count, 515);

    // Pin irregular acronym/name overrides that differ from naive camelCase table names.
    for (table_name, property_name, expected_src, expected_dst) in [
        ("Alert", "vmwareVCenters", "alertId", "vmwareVCenterId"),
        ("Alert", "iotFleets", "alertId", "iotFleetId"),
        (
            "GlobalOIDCProject",
            "teams",
            "globalOidcProjectId",
            "teamId",
        ),
        ("GlobalSSOProject", "teams", "globalSsoProjectId", "teamId"),
        (
            "Incident",
            "vmwareVCenters",
            "incidentId",
            "vmwareVCenterId",
        ),
        ("Incident", "iotFleets", "incidentId", "iotFleetId"),
        ("IoTFleet", "labels", "iotFleetId", "labelId"),
    ] {
        let table = find_table(table_name).ok_or(table_name)?;
        let relation = find_relation(table, property_name).ok_or(property_name)?;
        assert_eq!(
            join_table_columns(table, relation),
            (expected_src.to_string(), expected_dst.to_string()),
            "{table_name}.{property_name}"
        );
    }

    Ok(())
}
