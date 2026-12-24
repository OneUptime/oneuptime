//! A database that refuses writes, for the tests of what becomes of what it refused.

use sqlx::PgPool;

/// The error of a database that is short of connections for a moment: the same write goes
/// through a little later.
pub const PASSES: &str = "53300";
/// The error of a value that a column does not take: the same write is refused every time.
pub const REFUSED: &str = "22001";

/// PostgreSQL refuses the next `times` rows that are inserted into `table`, or of those whose
/// text says `about`, with the error `code`. Asked for once more, it begins anew.
///
/// # Errors
///
/// When the trigger that does so could not be made.
pub async fn refuse_inserts(
    pool: &PgPool,
    table: &str,
    about: &str,
    times: u32,
    code: &str,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"DROP TRIGGER IF EXISTS "refuse" ON "{table}";
           DROP SEQUENCE IF EXISTS "refused_{table}";
           CREATE SEQUENCE "refused_{table}";
           CREATE OR REPLACE FUNCTION "refuse_{table}"() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
             IF strpos(to_jsonb(NEW)::text, '{about}') > 0 THEN
               IF nextval('"refused_{table}"') <= {times} THEN
                 RAISE EXCEPTION 'the row is refused' USING ERRCODE = '{code}';
               END IF;
             END IF;
             RETURN NEW;
           END $$;
           CREATE TRIGGER "refuse" BEFORE INSERT ON "{table}"
           FOR EACH ROW EXECUTE FUNCTION "refuse_{table}"()"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await
        .map(drop)
}
