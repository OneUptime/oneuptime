import { EncryptionSecret } from "../../EnvironmentConfig";
import EncryptedColumnValue from "../Database/EncryptedColumnValue";
import Encryption from "../Encryption";
import { ENCRYPTION_KEY_CHECK_TEXT } from "../EncryptionKeyCheck";
import SaltedAES from "../SaltedAES";
import EncryptionSecretRotation, {
  KEY_CHECK_ROW_ID,
  RotationDatabase,
} from "./EncryptionSecretRotation";
import RotationTables, {
  quoteIdentifier,
  RotationColumn,
  RotationTable,
} from "./RotationTables";
import {
  ENCRYPTION_SECRET_ADOPTION_MOST_LISTED,
  ENCRYPTION_SECRET_ADOPTION_WORDS,
  EncryptionSecretAdoptionAnswer,
  UndecryptableColumn,
  UndecryptableRow,
} from "../../../Types/InstallationHealth/EncryptionSecretAdoption";
import { DataSource } from "typeorm";

/*
 * MAKING ENCRYPTION_SECRET THE DATABASE'S KEY, WHEN THE KEY THE DATA WAS
 * WRITTEN WITH IS LOST FOR GOOD (#13026,
 * Types/InstallationHealth/EncryptionSecretAdoption).
 *
 * The database's key check (#12874, InstanceEncryptionKeyCheck) is written
 * again with ENCRYPTION_SECRET, and the rotation's half of it is cleared:
 * from then on a OneUptime started with this key starts, and one started
 * with any other stops. Every stored value is read with the key - each
 * column a model marks `encrypted: true`, as a rotation walks them
 * (RotationTables) - and what does not decrypt is listed, by table and
 * column, with the first rows it is in, so the admin knows which
 * credentials to enter again. Nothing stored is changed: a value that does
 * not decrypt already reads as empty, and stays as it is until it is
 * entered again.
 *
 * Without `apply`, a dry run: it says whether ENCRYPTION_SECRET is the
 * database's key, and lists what does not decrypt with it.
 *
 * Refused while ENCRYPTION_SECRET_PREVIOUS is set: a rotation is under
 * way, and it marks the database as encrypted with the new key itself,
 * once it has re-encrypted every value.
 *
 * App/AdoptEncryptionSecret.ts runs it in a terminal (npm run
 * adopt-encryption-secret on Docker Compose), and OneUptime Health's
 * button on the encryption secret finding in the server
 * (App/API/AdminHealthActions).
 */

export enum AdoptionOutcome {
  Done = 0,
  // ENCRYPTION_SECRET_PREVIOUS is set: nothing changed.
  Refused = 3,
}

export interface AdoptionOptions {
  database: RotationDatabase;
  tables: Array<RotationTable>;
  // Write the key check; without it, a dry run.
  apply: boolean;
  // ENCRYPTION_SECRET: the key to make the database's.
  currentSecret: string;
  // ENCRYPTION_SECRET_PREVIOUS, when it is set.
  previousSecret: string | null;
  // How long to read stored values before answering; none: every one.
  readForMs?: number | undefined;
  batchSize?: number | undefined;
  // What it says, a line at a time; none: nothing.
  output?: ((line: string) => void) | undefined;
  now?: (() => number) | undefined;
}

// Its options but its database and the tables it reads: runOn finds them.
export type AdoptionSettings = Omit<
  AdoptionOptions,
  "database" | "tables" | "currentSecret" | "previousSecret"
>;

export interface AdoptionResult extends EncryptionSecretAdoptionAnswer {
  outcome: AdoptionOutcome;
  // Why it was refused, in English; null when it was not.
  refusal: string | null;
  // Whether ENCRYPTION_SECRET already was the database's key.
  wasTheKey: boolean;
}

/*
 * Recorded as written when OneUptime Health's run of it fails: Instance
 * Logs scrubs a word like "secret" followed by a space and another word, so
 * the setting is never followed by one here.
 */
export const ADOPTION_REFUSED_WHILE_ROTATING: string =
  "ENCRYPTION_SECRET_PREVIOUS is set: a rotation is under way, and once it has encrypted every value again, it makes the new key the database's itself. Finish the rotation first, or take ENCRYPTION_SECRET_PREVIOUS out, then run this again. Nothing was changed.";

const DEFAULT_BATCH_SIZE: number = 200;
const FIRST_ID: string = "00000000-0000-0000-0000-000000000000";

type Row = Record<string, unknown>;

function rowsOf(result: unknown): Array<Row> {
  return Array.isArray(result)
    ? (result.filter((row: unknown): boolean => {
        return Boolean(row) && typeof row === "object" && !Array.isArray(row);
      }) as Array<Row>)
    : [];
}

function plural(count: number, one: string, many: string): string {
  return `${count.toLocaleString("en-US")} ${count === 1 ? one : many}`;
}

export default class EncryptionSecretAdoption {
  private readonly options: AdoptionOptions;
  private readonly current: Buffer;
  private readonly batchSize: number;
  private readonly now: () => number;

  private constructor(options: AdoptionOptions) {
    this.options = options;
    this.current = SaltedAES.passphraseOf(options.currentSecret);
    this.batchSize = Math.max(1, options.batchSize || DEFAULT_BATCH_SIZE);
    this.now =
      options.now ||
      ((): number => {
        return Date.now();
      });
  }

  public static async run(options: AdoptionOptions): Promise<AdoptionResult> {
    return await new EncryptionSecretAdoption(options).run();
  }

  /*
   * The adoption of ENCRYPTION_SECRET by the database `dataSource` is
   * connected to, every table with an encrypted column read.
   */
  public static async runOn(
    dataSource: DataSource,
    settings: AdoptionSettings,
  ): Promise<AdoptionResult> {
    return await EncryptionSecretAdoption.run({
      ...settings,
      database: EncryptionSecretRotation.databaseOf(dataSource),
      tables: RotationTables.findEncrypted(dataSource),
      currentSecret: EncryptionSecret.toString(),
      previousSecret: Encryption.getPreviousSecret(),
    });
  }

  private say(line: string = ""): void {
    this.options.output?.(line);
  }

  private async run(): Promise<AdoptionResult> {
    if (this.options.previousSecret !== null) {
      this.say(ADOPTION_REFUSED_WHILE_ROTATING);

      return {
        outcome: AdoptionOutcome.Refused,
        refusal: ADOPTION_REFUSED_WHILE_ROTATING,
        wasTheKey: false,
        isWritten: false,
        undecryptable: [],
        isComplete: true,
      };
    }

    const keyCheck: string | null = await this.readKeyCheck();
    const wasTheKey: boolean = this.readsCheck(keyCheck);
    let isWritten: boolean = false;

    if (wasTheKey) {
      this.say(
        "ENCRYPTION_SECRET already is the key this database is encrypted with: there is nothing to adopt, and nothing was changed.",
      );
    } else if (this.options.apply) {
      await this.writeKeyCheck();
      isWritten = true;
      this.say(
        "ENCRYPTION_SECRET is now the key this database is encrypted with: OneUptime checks it at every start from now on, and a OneUptime started with any other key stops.",
      );
    } else {
      this.say(
        keyCheck
          ? "Dry run: nothing is changed. ENCRYPTION_SECRET is not the key this database is encrypted with. With --apply, it is made the database's key."
          : "Dry run: nothing is changed. The database has no key check yet. With --apply, ENCRYPTION_SECRET is made its key.",
      );
    }

    const read: { columns: Array<UndecryptableColumn>; isComplete: boolean } =
      await this.listUndecryptable();

    this.report(read.columns, read.isComplete);

    return {
      outcome: AdoptionOutcome.Done,
      refusal: null,
      wasTheKey: wasTheKey,
      isWritten: isWritten,
      undecryptable: read.columns,
      isComplete: read.isComplete,
    };
  }

  // ---------- The key check ----------

  private async readKeyCheck(): Promise<string | null> {
    const row: Row | undefined = rowsOf(
      await this.options.database.query(
        `SELECT "keyCheck" FROM "InstanceEncryptionKeyCheck" WHERE "_id" = $1`,
        [KEY_CHECK_ROW_ID],
      ),
    )[0];

    return typeof row?.["keyCheck"] === "string" && row["keyCheck"]
      ? row["keyCheck"]
      : null;
  }

  private readsCheck(checkValue: string | null): boolean {
    if (!checkValue) {
      return false;
    }

    try {
      return (
        SaltedAES.decryptStrict(checkValue, this.current) ===
        ENCRYPTION_KEY_CHECK_TEXT
      );
    } catch {
      return false;
    }
  }

  /*
   * The known text, encrypted with ENCRYPTION_SECRET, as the database's
   * key check; and no rotation's: none is under way.
   */
  private async writeKeyCheck(): Promise<void> {
    await this.options.database.query(
      `INSERT INTO "InstanceEncryptionKeyCheck" ("_id", "keyCheck", "rotationKeyCheck", "version") VALUES ($1, $2, NULL, 1) ON CONFLICT ("_id") DO UPDATE SET "keyCheck" = EXCLUDED."keyCheck", "rotationKeyCheck" = NULL`,
      [
        KEY_CHECK_ROW_ID,
        SaltedAES.encrypt(ENCRYPTION_KEY_CHECK_TEXT, this.current),
      ],
    );
  }

  // ---------- What does not decrypt ----------

  /*
   * Every table, in batches by id, each value read strictly with the key:
   * a ciphertext it does not read is one it did not write. Stops at the
   * time it was given, between batches.
   */
  private async listUndecryptable(): Promise<{
    columns: Array<UndecryptableColumn>;
    isComplete: boolean;
  }> {
    const columns: Array<UndecryptableColumn> = [];
    const stopAt: number | null =
      this.options.readForMs === undefined
        ? null
        : this.now() + this.options.readForMs;

    for (const table of this.options.tables) {
      const byColumn: Map<string, UndecryptableColumn> = new Map<
        string,
        UndecryptableColumn
      >();
      let after: string | null = null;

      for (;;) {
        if (stopAt !== null && this.now() > stopAt) {
          columns.push(...byColumn.values());
          return { columns, isComplete: false };
        }

        const rows: Array<Row> = rowsOf(
          await this.options.database.query(
            `SELECT ${this.selectListOf(table)} FROM ${quoteIdentifier(table.table)} WHERE ${after === null ? `"_id" >= $1` : `"_id" > $1`} AND (${this.anyColumnSql(table)}) ORDER BY "_id" LIMIT ${this.batchSize}`,
            [after === null ? FIRST_ID : after],
          ),
        );

        if (rows.length === 0) {
          break;
        }

        after = String(rows[rows.length - 1]!["__id"]);

        for (const row of rows) {
          for (const column of table.columns) {
            if (!(await this.holdsUndecryptable(column, row[column.column]))) {
              continue;
            }

            const entry: UndecryptableColumn = byColumn.get(column.column) || {
              table: table.table,
              column: column.column,
              count: 0,
              rows: [],
            };

            entry.count++;

            if (entry.rows.length < ENCRYPTION_SECRET_ADOPTION_MOST_LISTED) {
              entry.rows.push(this.rowOf(row));
            }

            byColumn.set(column.column, entry);
          }
        }
      }

      columns.push(...byColumn.values());
    }

    return { columns, isComplete: true };
  }

  // Whether a stored value holds a ciphertext the key does not read.
  private async holdsUndecryptable(
    column: RotationColumn,
    stored: unknown,
  ): Promise<boolean> {
    if (stored === null || stored === undefined) {
      return false;
    }

    let isUndecryptable: boolean = false;

    await EncryptedColumnValue.mapCiphertexts(
      column.metadata,
      stored,
      async (ciphertext: string): Promise<string> => {
        // An empty text the key wrote reads as "": only null is another key's.
        if (SaltedAES.decryptStrict(ciphertext, this.current) === null) {
          isUndecryptable = true;
        }

        return ciphertext;
      },
    );

    return isUndecryptable;
  }

  private rowOf(row: Row): UndecryptableRow {
    const name: unknown = row["__name"];
    const projectId: unknown = row["__projectId"];

    return {
      id: String(row["__id"]),
      ...(typeof name === "string" && name ? { name: name.slice(0, 200) } : {}),
      ...(typeof projectId === "string" && projectId
        ? { projectId: projectId }
        : {}),
    };
  }

  private selectListOf(table: RotationTable): string {
    const columns: Array<string> = [`"_id"::text AS "__id"`];

    if (table.nameColumn) {
      columns.push(`${quoteIdentifier(table.nameColumn)}::text AS "__name"`);
    }

    if (table.projectIdColumn) {
      columns.push(
        `${quoteIdentifier(table.projectIdColumn)}::text AS "__projectId"`,
      );
    }

    for (const column of table.columns) {
      columns.push(quoteIdentifier(column.column));
    }

    return columns.join(", ");
  }

  private anyColumnSql(table: RotationTable): string {
    return table.columns
      .map((column: RotationColumn): string => {
        return `${quoteIdentifier(column.column)} IS NOT NULL`;
      })
      .join(" OR ");
  }

  // What does not decrypt, said a line at a time.
  private report(
    columns: Array<UndecryptableColumn>,
    isComplete: boolean,
  ): void {
    this.say();

    if (columns.length === 0) {
      this.say(
        isComplete
          ? ENCRYPTION_SECRET_ADOPTION_WORDS.allDecrypt
          : "Every stored value read decrypts with it.",
      );
    } else {
      this.say(ENCRYPTION_SECRET_ADOPTION_WORDS.listed);

      for (const column of columns) {
        this.say(
          `  ${column.table}.${column.column}: ${plural(column.count, "value", "values")}`,
        );

        for (const row of column.rows) {
          const name: string = row.name ? `"${row.name}" ` : "";
          const project: string = row.projectId
            ? `, project ${row.projectId}`
            : "";
          this.say(`    - ${name}(id ${row.id}${project})`);
        }

        if (column.count > column.rows.length) {
          this.say(
            `    - and ${plural(column.count - column.rows.length, "more", "more")}`,
          );
        }
      }
    }

    if (!isComplete) {
      this.say(
        "The reading stopped at its time, so there may be more: the dry run in a terminal reads them all.",
      );
    }

    this.say();
    this.say(ENCRYPTION_SECRET_ADOPTION_WORDS.hashedOnly);
  }
}
