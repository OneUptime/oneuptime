//! How a table or view of ClickHouse is compared with the release's.

use super::{BaselineColumnDef, BaselineObject};
use std::collections::{BTreeMap, BTreeSet};

/// `kind`, a column's type, for a comparison: ClickHouse prints the same type with other spaces and
/// letters at times.
pub fn normalize_type(kind: &str) -> String {
    kind.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

impl BaselineColumnDef {
    /// Its type, such as `Map(String, String)`, without its default and codec.
    pub fn column_type(&self) -> &str {
        let definition = self.definition.as_str();
        let name_end = definition.find([' ', '(']).unwrap_or(definition.len());
        let (name, rest) = definition.split_at(name_end);
        let brackets = rest
            .strip_prefix('(')
            .and_then(super::closing_bracket)
            .map(|end| end + "()".len());
        &definition[..name.len() + brackets.unwrap_or(0)]
    }

    /// Whether it holds the state of an aggregate function, which only a view fills.
    pub fn is_aggregate(&self) -> bool {
        let kind = normalize_type(self.column_type());
        kind.starts_with("aggregatefunction(") || kind.starts_with("simpleaggregatefunction(")
    }

    /// Whether `kind`, a type as ClickHouse prints it, is this column's.
    pub fn is_of_type(&self, kind: &str) -> bool {
        normalize_type(self.column_type()) == normalize_type(kind)
    }
}

impl BaselineObject {
    /// The table a materialized view fills, or none for one that holds its rows itself.
    pub fn fills_table(&self) -> Option<&str> {
        word_after(&self.statement, " TO __OU_DATABASE__.")
    }

    /// The table a materialized view reads.
    pub fn reads_table(&self) -> Option<&str> {
        word_after(&self.statement, "FROM __OU_DATABASE__.")
    }

    /// Whether `stored`, the definition of a view as ClickHouse has it, reads the table that this
    /// view reads, fills the one it fills, and has all of its aggregate functions.
    pub fn is_defined_by(&self, stored: &str) -> bool {
        let words: BTreeSet<String> = stored
            .split(is_no_word)
            .map(str::to_ascii_lowercase)
            .collect();
        let functions = state_functions(stored);
        let mut tables = self.reads_table().into_iter().chain(self.fills_table());
        tables.all(|table| words.contains(&table.to_ascii_lowercase()))
            && state_functions(&self.statement).is_subset(&functions)
    }

    /// Whether the aggregate columns of this table are of the same types in `live`, which has the
    /// type of each column. A view can fill them only then.
    pub fn has_aggregate_types(&self, live: &BTreeMap<String, String>) -> bool {
        self.column_definitions
            .iter()
            .filter(|column| column.is_aggregate())
            .filter_map(|column| live.get(&column.name).map(|kind| (column, kind)))
            .all(|(column, kind)| column.is_of_type(kind))
    }
}

fn is_no_word(c: char) -> bool {
    !c.is_ascii_alphanumeric() && c != '_'
}

fn word_after<'a>(text: &'a str, marker: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(marker)?;
    let word = rest.split(is_no_word).next()?;
    (!word.is_empty()).then_some(word)
}

/// The functions of `sql` that give the state of an aggregate, such as `sumState`, in small letters.
fn state_functions(sql: &str) -> BTreeSet<String> {
    sql.split('(')
        .filter_map(|before| before.rsplit(is_no_word).next())
        .filter(|name| name.ends_with("State"))
        .map(str::to_ascii_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::ClickHouseBaseline;
    use super::*;
    use crate::client::ClickHouseError;

    fn column(definition: &str) -> BaselineColumnDef {
        BaselineColumnDef {
            name: "c".to_string(),
            definition: definition.to_string(),
        }
    }

    #[test]
    fn a_column_is_compared_by_its_type_alone() {
        for (definition, kind) in [
            ("String", "String"),
            ("DateTime CODEC(Delta, ZSTD(1))", "DateTime"),
            ("UInt8 DEFAULT toUInt8(1)", "UInt8"),
            (
                "Map(LowCardinality(String), String) DEFAULT map() CODEC(ZSTD(3))",
                "Map(LowCardinality(String), String)",
            ),
            (
                "AggregateFunction(sum, Float64)",
                "AggregateFunction(sum, Float64)",
            ),
        ] {
            assert_eq!(column(definition).column_type(), kind);
        }
        let sum = column("AggregateFunction(sum, Float64)");
        assert!(sum.is_aggregate());
        assert!(sum.is_of_type("AggregateFunction(sum,Float64)"));
        assert!(!sum.is_of_type("AggregateFunction(sum, Nullable(Float64))"));
        assert!(column("SimpleAggregateFunction(max, DateTime)").is_aggregate());
        assert!(!column("Float64 DEFAULT 0").is_aggregate());
    }

    #[test]
    fn a_view_is_compared_by_its_tables_and_aggregate_functions() -> Result<(), ClickHouseError> {
        let baseline = ClickHouseBaseline::parse(
            "-- ou:statement Agg_mv\n\
             CREATE MATERIALIZED VIEW __OU_DATABASE__.Agg_mv TO __OU_DATABASE__.AggLocal\n\
             (\n    `sumState` AggregateFunction(sum, Float64)\n)\n\
             AS SELECT sumState(value) AS sumState\nFROM __OU_DATABASE__.ItemV3Local\n",
        )?;
        let view = &baseline.objects()[0];
        assert_eq!(view.fills_table(), Some("AggLocal"));
        assert_eq!(view.reads_table(), Some("ItemV3Local"));
        let stored = "CREATE MATERIALIZED VIEW db.Agg_mv TO db.AggLocal (`sumState` AggregateFunction(sum, Float64)) AS SELECT sumState(value) AS sumState FROM db.ItemV3Local";
        assert!(view.is_defined_by(stored));
        assert!(!view.is_defined_by(&stored.replace("ItemV3Local", "ItemV2Local")));
        assert!(!view.is_defined_by(&stored.replace("ItemV3Local", "ItemV3LocalOld")));
        assert!(!view.is_defined_by(&stored.replace("AggLocal", "AggV2Local")));
        assert!(!view.is_defined_by(&stored.replace("sumState(value)", "sumMapState(value)")));
        Ok(())
    }
}
