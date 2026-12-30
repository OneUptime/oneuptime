//! What a data check measures, as far as reading a database needs it
//! (Node's `Common/Types/DataObservability/DataCheckType.ts` at `9d77202ce4e`).

/// Percent of rows whose column is empty (NULL).
pub const NULL_PERCENT: &str = "Null Percent";
/// Percent of non-empty values that repeat another row's.
pub const DUPLICATE_PERCENT: &str = "Duplicate Percent";
/// How many different values the column holds.
pub const DISTINCT_COUNT: &str = "Distinct Count";
/// The column's least value.
pub const MINIMUM: &str = "Minimum";
/// The column's largest value.
pub const MAXIMUM: &str = "Maximum";
/// The column's average.
pub const AVERAGE: &str = "Average";
/// The column's values added up; 0 for no rows.
pub const SUM: &str = "Sum";
/// Percent of non-empty values outside an accepted list.
pub const INVALID_PERCENT: &str = "Invalid Percent";
/// Percent of non-empty values that do not match a pattern.
pub const FORMAT_MISMATCH_PERCENT: &str = "Format Mismatch Percent";
/// Rows whose value has no match in another table's column.
pub const ORPHAN_COUNT: &str = "Orphan Count";
/// Rows in the table.
pub const ROW_COUNT: &str = "Row Count";
/// The number a read-only query returns.
pub const CUSTOM_SQL: &str = "Custom SQL";
/// How many rows a read-only query returns.
pub const FAILING_ROWS: &str = "Failing Rows";
/// A test of the project's dbt models, run by dbt: OneUptime never runs it.
pub const DBT_TEST: &str = "dbt Test";

/// `Object.values(DataCheckType)`, in their order.
pub const ALL_DATA_CHECK_TYPES: [&str; 14] = [
    NULL_PERCENT,
    DUPLICATE_PERCENT,
    DISTINCT_COUNT,
    MINIMUM,
    MAXIMUM,
    AVERAGE,
    SUM,
    INVALID_PERCENT,
    FORMAT_MISMATCH_PERCENT,
    ORPHAN_COUNT,
    ROW_COUNT,
    CUSTOM_SQL,
    FAILING_ROWS,
    DBT_TEST,
];

/// `COLUMN_CHECK_TYPES`: the checks that read one column, and so need one named.
pub const COLUMN_CHECK_TYPES: [&str; 10] = [
    NULL_PERCENT,
    DUPLICATE_PERCENT,
    DISTINCT_COUNT,
    MINIMUM,
    MAXIMUM,
    AVERAGE,
    SUM,
    INVALID_PERCENT,
    FORMAT_MISMATCH_PERCENT,
    ORPHAN_COUNT,
];

/// `SAMPLEABLE_CHECK_TYPES`: the checks a share of the rows answers as well as all of them.
pub const SAMPLEABLE_CHECK_TYPES: [&str; 4] = [
    NULL_PERCENT,
    AVERAGE,
    INVALID_PERCENT,
    FORMAT_MISMATCH_PERCENT,
];

/// `FAILING_ROW_CHECK_TYPES`: the checks whose failing rows can be named.
pub const FAILING_ROW_CHECK_TYPES: [&str; 4] = [
    FAILING_ROWS,
    INVALID_PERCENT,
    FORMAT_MISMATCH_PERCENT,
    ORPHAN_COUNT,
];

/// The most accepted values one check compares against.
pub const MAX_ACCEPTED_VALUES: usize = 200;

/// The most segments one run reports: the largest, by rows.
pub const MAX_SEGMENTS_PER_CHECK: usize = 100;

/// The most failing rows kept of one run.
pub const MAX_FAILING_ROWS: usize = 20;

/// `isColumnCheckType`.
pub fn is_column_check_type(check_type: &str) -> bool {
    COLUMN_CHECK_TYPES.contains(&check_type)
}

/// `isQueryCheckType`: the checks a person writes the query of.
pub fn is_query_check_type(check_type: &str) -> bool {
    check_type == CUSTOM_SQL || check_type == FAILING_ROWS
}

/// `isSampleableCheckType`.
pub fn is_sampleable_check_type(check_type: &str) -> bool {
    SAMPLEABLE_CHECK_TYPES.contains(&check_type)
}

/// The checks a person adds and OneUptime runs: every type but dbt's.
pub fn is_runnable_check_type(check_type: &str) -> bool {
    check_type != DBT_TEST && ALL_DATA_CHECK_TYPES.contains(&check_type)
}

/// `DataAssetKind`: what kind of thing a data asset is.
pub mod asset_kind {
    /// A table.
    pub const TABLE: &str = "Table";
    /// A view: no rows of its own.
    pub const VIEW: &str = "View";
    /// A materialized view.
    pub const MATERIALIZED_VIEW: &str = "Materialized View";
    /// A partitioned table, its partitions folded in.
    pub const PARTITIONED_TABLE: &str = "Partitioned Table";
    /// A foreign table: its rows are elsewhere.
    pub const FOREIGN_TABLE: &str = "Foreign Table";
    /// A path in a bucket, watched like a table.
    pub const STORAGE_PATH: &str = "Storage Path";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runnable_types_are_every_type_but_dbt_tests() {
        assert!(is_runnable_check_type(NULL_PERCENT));
        assert!(is_runnable_check_type(FAILING_ROWS));
        assert!(!is_runnable_check_type(DBT_TEST));
        assert!(!is_runnable_check_type("Null percent"));
        assert!(is_query_check_type(CUSTOM_SQL));
        assert!(!is_query_check_type(ROW_COUNT));
        assert!(is_column_check_type(ORPHAN_COUNT));
        assert!(!is_column_check_type(ROW_COUNT));
        assert!(is_sampleable_check_type(AVERAGE));
        assert!(!is_sampleable_check_type(SUM));
    }
}
