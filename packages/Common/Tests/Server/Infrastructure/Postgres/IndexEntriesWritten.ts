import { DataSource } from "typeorm";

/*
 * THE INDEX ENTRIES A WRITE ADDS, READ FROM THE WAL.
 *
 * Postgres keeps no count of the entries written into an index
 * (pg_stat_all_indexes counts scans and reads), but each entry written into
 * a B-tree leaf is a WAL record of its own: INSERT_LEAF, INSERT_POST when it
 * joins a posting list, or the SPLIT_L / SPLIT_R of the leaf it lands on.
 * So the records that name an index's file, between where the WAL stood
 * before a write and where it stands after it, are the entries the write
 * added to that index - however many statements, triggers and foreign key
 * actions the write ran. pg_walinspect reads them.
 *
 * For the Postgres suites only: pg_walinspect is a contrib extension
 * (Postgres 15 on), installed by a superuser - here into the suite's own
 * schema, so dropping the schema drops it - unless the database has it.
 */

// A B-tree's WAL records that add an entry to a leaf.
const ENTRY_RECORDS: Array<string> = [
  "INSERT_LEAF",
  "INSERT_POST",
  "SPLIT_L",
  "SPLIT_R",
];

export default class IndexEntriesWritten {
  private database: DataSource;
  private functions: string;

  private constructor(database: DataSource, functions: string) {
    this.database = database;
    this.functions = functions;
  }

  /*
   * pg_walinspect, in `schema` unless the database has it already. Every
   * write commits synchronously, so the WAL is on disk - and readable - by
   * the time it answers.
   */
  public static async install(
    database: DataSource,
    schema: string,
  ): Promise<IndexEntriesWritten> {
    await database.query(
      `CREATE EXTENSION IF NOT EXISTS pg_walinspect WITH SCHEMA "${schema}"`,
    );
    await database.query("SET synchronous_commit = on");

    const rows: Array<{ functions: string }> = await database.query(
      `SELECT extnamespace::regnamespace::text AS functions
         FROM pg_extension WHERE extname = 'pg_walinspect'`,
    );

    return new IndexEntriesWritten(database, rows[0]!.functions);
  }

  // The entries `write` adds to each index of `table`, by index name.
  public async of(
    table: string,
    write: () => Promise<unknown>,
  ): Promise<Record<string, number>> {
    const start: string = (
      await this.database.query(
        "SELECT pg_current_wal_insert_lsn()::text AS lsn",
      )
    )[0].lsn;

    await write();

    const stop: string = (
      await this.database.query(
        "SELECT pg_current_wal_flush_lsn()::text AS lsn",
      )
    )[0].lsn;

    const rows: Array<{ name: string; entries: number }> =
      await this.database.query(
        `SELECT ic.relname AS name,
                count(r.record_type)::int AS entries
           FROM pg_index i
           JOIN pg_class ic ON ic.oid = i.indexrelid
           JOIN pg_am am ON am.oid = ic.relam AND am.amname = 'btree'
           LEFT JOIN ${this.functions}.pg_get_wal_records_info($1::pg_lsn, $2::pg_lsn) r
             ON r.resource_manager = 'Btree'
            AND r.record_type = ANY($3::text[])
            AND r.block_ref ~ ('rel [0-9]+/[0-9]+/' || pg_relation_filenode(ic.oid) || ' ')
          WHERE i.indrelid = $4::regclass
          GROUP BY ic.relname`,
        [start, stop, ENTRY_RECORDS, table],
      );

    const entries: Record<string, number> = {};

    for (const row of rows) {
      entries[row.name] = row.entries;
    }

    return entries;
  }

  // The entries `write` adds to all of `table`'s B-trees.
  public async totalOf(
    table: string,
    write: () => Promise<unknown>,
  ): Promise<number> {
    return Object.values(await this.of(table, write)).reduce(
      (sum: number, entries: number): number => {
        return sum + entries;
      },
      0,
    );
  }
}
