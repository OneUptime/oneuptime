//! A database that stops answering in the middle of what a change of a record leads to, for the
//! tests of what is left to do then.

use sqlx::{raw_sql, AssertSqlSafe, PgPool};

/// Tables of a test database that fail until [`Self::end`]. One at a time.
#[derive(Debug)]
#[must_use]
pub struct Outage {
    /// What has the tables answer again.
    restores: String,
}

impl Outage {
    /// Once a row of `after` is changed or deleted, none of `tables` can be read.
    pub async fn of_reads(
        pool: &PgPool,
        after: &str,
        tables: &[&str],
    ) -> Result<Self, sqlx::Error> {
        let rename = |from: &str, to: &str| -> String {
            let rename_one = |table: &&str| {
                format!(r#"ALTER TABLE IF EXISTS "{table}{from}" RENAME TO "{table}{to}";"#)
            };
            tables.iter().map(rename_one).collect()
        };
        let (hide, show) = (rename("", "Hidden"), rename("Hidden", ""));
        let begins = format!(
            r#"CREATE FUNCTION "hide_tables"() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN {hide} RETURN NULL; END $$;
               CREATE TRIGGER "hides_tables" AFTER UPDATE OR DELETE ON "{after}"
                 FOR EACH STATEMENT EXECUTE FUNCTION "hide_tables"();"#
        );
        let restores = format!(
            r#"DROP TRIGGER "hides_tables" ON "{after}"; DROP FUNCTION "hide_tables"(); {show}"#
        );
        Self::begin(pool, begins, restores).await
    }

    /// No row of `tables` can be written.
    pub async fn of_writes(pool: &PgPool, tables: &[&str]) -> Result<Self, sqlx::Error> {
        let refuse = |table: &&str| {
            format!(
                r#"CREATE TRIGGER "refuses_writes" BEFORE INSERT OR UPDATE OR DELETE ON "{table}"
                     FOR EACH STATEMENT EXECUTE FUNCTION "refuse_writes"();"#
            )
        };
        let accept = |table: &&str| format!(r#"DROP TRIGGER "refuses_writes" ON "{table}";"#);
        let begins = format!(
            r#"CREATE FUNCTION "refuse_writes"() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN RAISE EXCEPTION 'the disk is full' USING ERRCODE = 'disk_full'; END $$;
               {}"#,
            tables.iter().map(refuse).collect::<String>()
        );
        let restores = format!(
            r#"{} DROP FUNCTION "refuse_writes"();"#,
            tables.iter().map(accept).collect::<String>()
        );
        Self::begin(pool, begins, restores).await
    }

    async fn begin(pool: &PgPool, begins: String, restores: String) -> Result<Self, sqlx::Error> {
        raw_sql(AssertSqlSafe(begins)).execute(pool).await?;
        Ok(Self { restores })
    }

    /// Has the database answer again.
    pub async fn end(self, pool: &PgPool) -> Result<(), sqlx::Error> {
        raw_sql(AssertSqlSafe(self.restores)).execute(pool).await?;
        Ok(())
    }
}
