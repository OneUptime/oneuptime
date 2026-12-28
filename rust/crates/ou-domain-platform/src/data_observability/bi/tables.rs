//! The tables a BI tool names, and the tables a query names (Node's `Bi/BiTables.ts`, at
//! `9d77202ce4e`): delegates to [`ou_data_source_reader::sql_tables`] so server and probe share
//! one dialect-aware reader.

pub use ou_data_source_reader::sql_tables::{
    bi_table_key, bi_table_name, read_qualified_name, read_qualified_name_for_dialect,
    read_sql_tables, read_sql_tables_for_dialect, unique_tables, BiTableDefaults, BiTableRef,
    SqlTableDialect, MAX_BI_NAME_LENGTH, MAX_TABLES_PER_DASHBOARD,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn names(tables: &[BiTableRef]) -> Vec<String> {
        tables.iter().map(bi_table_name).collect()
    }

    #[test]
    fn a_qualified_name_is_read_with_its_defaults() {
        let defaults = BiTableDefaults {
            database: Some("shop".to_string()),
            engine: Some("postgres".to_string()),
            ..BiTableDefaults::default()
        };
        let found = read_qualified_name(r#""Public"."Orders""#, &defaults);
        assert_eq!(
            found,
            Some(BiTableRef {
                database: Some("shop".to_string()),
                schema: Some("Public".to_string()),
                table: "Orders".to_string(),
                engine: Some("postgres".to_string()),
                host: None,
                is_database_exact: false,
                is_entity_set: false,
            })
        );
        let three = read_qualified_name("[warehouse].[dbo].[sales]", &BiTableDefaults::default());
        assert_eq!(
            three
                .as_ref()
                .map(|found| (found.database.as_deref(), found.is_database_exact)),
            Some((Some("warehouse"), true))
        );
        // A catalog before the database is let go; five parts are no name.
        assert_eq!(
            read_qualified_name("cat.db.s.t", &BiTableDefaults::default())
                .map(|found| bi_table_name(&found)),
            Some("db.s.t".to_string())
        );
        assert_eq!(read_qualified_name("", &BiTableDefaults::default()), None);
    }

    #[test]
    fn a_querys_tables_are_what_follows_from_and_join_its_ctes_and_comments_left_out() {
        let sql = r#"
            -- FROM ignored.comment
            WITH recent AS (SELECT * FROM raw.orders WHERE created > '2026-01-01 FROM nope')
            /* JOIN ignored.block */
            SELECT * FROM recent r
            JOIN public.customers c ON c.id = r.customer_id
            LEFT JOIN "analytics"."Refunds" f ON f.order_id = r.id
            WHERE r.id IN (SELECT id FROM public.extra e, public.more AS m WHERE 1 = 1)
              AND r.x IN (SELECT 1 FROM {{ template }} )
        "#;
        assert_eq!(
            names(&read_sql_tables(sql, &BiTableDefaults::default())),
            vec![
                "raw.orders",
                "public.customers",
                "analytics.Refunds",
                "public.extra",
                "public.more"
            ]
        );
        assert_eq!(
            names(&unique_tables(read_sql_tables(
                "select * from a.b join A.B on 1=1",
                &BiTableDefaults::default()
            ))),
            vec!["a.b"]
        );
    }

    #[test]
    fn a_query_is_read_with_javascripts_white_space_and_ascii_case_folding() {
        // Each answer is Node's: its `\s` holds U+FEFF and not U+0085, and its `/i` takes neither
        // the Kelvin sign for a `k` nor the long s for an `s`.
        let read = |sql: &str| names(&read_sql_tables(sql, &BiTableDefaults::default()));
        let none: Vec<String> = Vec::new();
        assert_eq!(read("SELECT * FROM \u{212A}elvin.t"), none);
        assert_eq!(read("SELECT * FROM \u{17F}chema.t"), none);
        assert_eq!(read("SELECT * FROM\u{FEFF}x.t"), vec!["x.t"]);
        assert_eq!(read("SELECT * FROM\u{85}x.t"), none);
        assert_eq!(
            read("SELECT * FROM a.b\u{FEFF},\u{FEFF}c.d"),
            vec!["a.b", "c.d"]
        );
        assert_eq!(read("SELECT * FROM a.b\u{85},\u{85}c.d"), vec!["a.b"]);
        assert_eq!(read("SELECT * FROM a.b \u{212A}, c.d"), vec!["a.b"]);
        assert_eq!(
            read("WITH \u{212A}x AS (SELECT 1) SELECT * FROM \u{212A}x"),
            none
        );
        // `a\u{17F}` is no AS, so x is no CTE.
        assert_eq!(
            read("with x a\u{17F} (select 1) select * from x"),
            vec!["x"]
        );
        assert_eq!(
            read("with x as (select 1) select * from x, y.z"),
            vec!["y.z"]
        );
        assert_eq!(read("SELECT * FROM a .\u{FEFF} b"), vec!["a.b"]);
        assert_eq!(
            read("select * fRoM a.b JoIn c.d on 1=1"),
            vec!["a.b", "c.d"]
        );
    }
}
