import EncryptedColumnValue from "../Database/EncryptedColumnValue";
import { ENCRYPTION_KEY_CHECK_TEXT } from "../EncryptionKeyCheck";
import PresentedKey from "../PresentedKey/PresentedKey";
import SaltedAES from "../SaltedAES";
import KeyOfCiphertext, {
  CiphertextKey,
  CiphertextReading,
} from "./KeyOfCiphertext";
import RotationTables, {
  PENDING_REHASH_TABLE,
  quoteIdentifier,
  RehashedOnUseColumn,
  RehashedOnUseKind,
  RotationColumn,
  RotationTable,
  storedAsHashSql,
} from "./RotationTables";
import {
  ENCRYPTED_VALUE_PREFIX,
  isEncryptedValue,
} from "../../../Types/Database/EncryptedValue";
import TableColumnType from "../../../Types/Database/TableColumnType";
import ObjectID from "../../../Types/ObjectID";
import { DataSource, QueryRunner } from "typeorm";

/*
 * ROTATING ENCRYPTION_SECRET ON AN INSTALL THAT HOLDS DATA (#12875).
 *
 * ENCRYPTION_SECRET encrypts every column a model marks `encrypted: true`,
 * keys the lookup hash of every presented key kept encrypted, and keys the
 * hash of what is kept only as a hash. Changing it alone makes all of it
 * unreadable (#12874). A rotation is instead:
 *
 *   1. OneUptime restarted with the new key as ENCRYPTION_SECRET and the old
 *      one as ENCRYPTION_SECRET_PREVIOUS. It then reads what either wrote
 *      (Encryption.decrypt), finds a key's hash under either, and writes with
 *      the new one only.
 *   2. This: every value the old key encrypted, encrypted again with the new
 *      one, table by table in batches, and every lookup hash made again. At
 *      the end the database's key check (#12874) is written with the new key,
 *      so a OneUptime started without the new key - or without the old one
 *      before this has finished - stops at boot rather than read "".
 *   3. ENCRYPTION_SECRET_PREVIOUS taken out, once what is kept only as a
 *      hash (RehashedOnUseColumn) has been presented and hashed again, or
 *      reissued: this lists what has not. The first process started
 *      without it then ends the rotation, and the list (RotationEnd).
 *
 * Each value is read with the key that wrote it (KeyOfCiphertext), so a run
 * that is interrupted is run again: what the first run re-encrypted reads
 * with the new key and is left as it is. A row is written only while it is
 * the row read (its xmin), so a value OneUptime changed meanwhile is read
 * again, never overwritten. And it walks every table again until a walk
 * finds nothing left to re-encrypt: a value a process still running with
 * only the old key wrote behind it is found, and the key check is written
 * only once none is left.
 *
 * Without `apply` it changes nothing: it counts the rows that hold encrypted
 * values and what is kept only as a hash, and checks that a sample of the
 * stored values decrypts with the old key.
 */

export enum RotationOutcome {
  Done = 0,
  // A key is not the one the database was encrypted with: nothing changed.
  Refused = 3,
  // Values were still being written with the old key: run it again.
  RunAgain = 4,
}

export type RotationQuery = (
  sql: string,
  params?: Array<unknown>,
) => Promise<unknown>;

export interface RotationDatabase {
  query: RotationQuery;
  // `work`'s statements, in one transaction.
  transaction: <T>(work: (query: RotationQuery) => Promise<T>) => Promise<T>;
}

export interface RotationOptions {
  database: RotationDatabase;
  tables: Array<RotationTable>;
  rehashedOnUse: Array<RehashedOnUseColumn>;
  // Re-encrypt; without it, a dry run.
  apply: boolean;
  // ENCRYPTION_SECRET: the key values are encrypted with from now on.
  currentSecret: string;
  // ENCRYPTION_SECRET_PREVIOUS: the key they were encrypted with; null before a rotation.
  previousSecret: string | null;
  batchSize?: number | undefined;
  output: (line: string) => void;
}

// A rotation's options but its database and what it walks: runOn finds them.
export type RotationSettings = Omit<
  RotationOptions,
  "database" | "tables" | "rehashedOnUse"
>;

export interface TableTally {
  rotated: number;
  current: number;
  unreadable: number;
  ambiguous: number;
  lookupHashes: number;
  changedMeanwhile: number;
}

export const DEFAULT_BATCH_SIZE: number = 200;

/*
 * What a rotation voids, said before it starts: what is signed or derived
 * with ENCRYPTION_SECRET, and kept nowhere it could be made again from
 * (Docs: self-hosted/secrets).
 */
export const WHAT_ROTATING_BREAKS: string =
  "Rotating ENCRYPTION_SECRET signs every user out (sign-in tokens are signed with it) and voids every two-factor backup code: users sign in again and make new backup codes. Password reset and verification links already sent stop working. Exceptions, security detections and the episodes private incidents and alerts open are grouped by fingerprints keyed with it: those seen after the rotation start new groups instead of joining the ones before. Backups made before the rotation restore only with the previous key: keep it with them.";

// The key check's row (InstanceEncryptionKeyCheckService).
export const KEY_CHECK_ROW_ID: string = "00000000-0000-0000-0000-000000000000";

const FIRST_ID: string = "00000000-0000-0000-0000-000000000000";
const SAMPLE_SIZE: number = 24;
const SAMPLE_PER_COLUMN: number = 3;
const SAMPLE_STATEMENT_TIMEOUT_MS: number = 5000;
const MOST_WALKS: number = 3;
const MOST_TRIES_OF_A_ROW: number = 3;
const MOST_LISTED: number = 50;

type Row = Record<string, unknown>;

interface KeyCheckRow {
  keyCheck: string | null;
  rotationKeyCheck: string | null;
}

type SampleTally = Record<CiphertextKey, number>;

function rowsOf(result: unknown): Array<Row> {
  return Array.isArray(result)
    ? (result.filter((row: unknown): boolean => {
        return Boolean(row) && typeof row === "object" && !Array.isArray(row);
      }) as Array<Row>)
    : [];
}

// How many rows an UPDATE changed: postgres answers `[rows, rowCount]`.
function affectedRowCount(result: unknown): number {
  return Array.isArray(result) &&
    result.length === 2 &&
    typeof result[1] === "number"
    ? result[1]
    : 0;
}

function countOf(result: unknown): number {
  const value: unknown = rowsOf(result)[0]?.["count"];
  const count: number = Number(value);
  return Number.isFinite(count) ? count : 0;
}

function plural(count: number, one: string, many: string): string {
  return `${count.toLocaleString("en-US")} ${count === 1 ? one : many}`;
}

function emptyTally(): TableTally {
  return {
    rotated: 0,
    current: 0,
    unreadable: 0,
    ambiguous: 0,
    lookupHashes: 0,
    changedMeanwhile: 0,
  };
}

/*
 * A value to store, as a query parameter: a JSON column's as its JSON text -
 * an object, a list, or a string - and any other column's as it is.
 */
function parameterOf(column: RotationColumn | null, value: unknown): unknown {
  if (column?.metadata.type === TableColumnType.JSON) {
    return JSON.stringify(value);
  }

  return value !== null && typeof value === "object"
    ? JSON.stringify(value)
    : value;
}

export default class EncryptionSecretRotation {
  private readonly options: RotationOptions;
  private readonly current: Buffer;
  private readonly previous: Buffer | null;
  private readonly batchSize: number;

  private constructor(options: RotationOptions) {
    this.options = options;
    this.current = SaltedAES.passphraseOf(options.currentSecret);
    this.previous =
      options.previousSecret === null
        ? null
        : SaltedAES.passphraseOf(options.previousSecret);
    this.batchSize = Math.max(1, options.batchSize || DEFAULT_BATCH_SIZE);
  }

  public static async run(options: RotationOptions): Promise<RotationOutcome> {
    return await new EncryptionSecretRotation(options).run();
  }

  /*
   * A rotation of the database `dataSource` is connected to: every table
   * with an encrypted column, and every column kept only as a hash
   * (RotationTables). RotateEncryptionSecret.ts runs it.
   */
  public static async runOn(
    dataSource: DataSource,
    settings: RotationSettings,
  ): Promise<RotationOutcome> {
    return await EncryptionSecretRotation.run({
      ...settings,
      database: EncryptionSecretRotation.databaseOf(dataSource),
      tables: RotationTables.findEncrypted(dataSource),
      rehashedOnUse: RotationTables.findRehashedOnUse(dataSource),
    });
  }

  /*
   * A rotation's statements over a TypeORM data source: each transaction on
   * a connection of its own, rolled back when its work throws.
   */
  public static databaseOf(dataSource: DataSource): RotationDatabase {
    return {
      query: (sql: string, params?: Array<unknown>): Promise<unknown> => {
        return dataSource.query(sql, params);
      },
      transaction: async <T>(
        work: (query: RotationQuery) => Promise<T>,
      ): Promise<T> => {
        const runner: QueryRunner = dataSource.createQueryRunner();

        await runner.connect();

        try {
          await runner.startTransaction();

          const result: T = await work(
            (sql: string, params?: Array<unknown>): Promise<unknown> => {
              return runner.query(sql, params);
            },
          );

          await runner.commitTransaction();

          return result;
        } catch (err) {
          if (runner.isTransactionActive) {
            await runner.rollbackTransaction().catch(() => {
              // The connection is released below either way.
            });
          }

          throw err;
        } finally {
          await runner.release();
        }
      },
    };
  }

  private say(line: string = ""): void {
    this.options.output(line);
  }

  private async run(): Promise<RotationOutcome> {
    const { previousSecret, currentSecret, apply } = this.options;

    if (previousSecret !== null && previousSecret === currentSecret) {
      this.say(
        "ENCRYPTION_SECRET_PREVIOUS is the same as ENCRYPTION_SECRET: there is nothing to rotate. Nothing was changed.",
      );
      return RotationOutcome.Refused;
    }

    if (apply && previousSecret === null) {
      this.say(
        "ENCRYPTION_SECRET_PREVIOUS is not set. Set ENCRYPTION_SECRET to the new key and ENCRYPTION_SECRET_PREVIOUS to the key it replaces, restart OneUptime with both, then run this again. Nothing was changed.",
      );
      return RotationOutcome.Refused;
    }

    this.say(
      apply
        ? "Rotating ENCRYPTION_SECRET: every value ENCRYPTION_SECRET_PREVIOUS encrypted is encrypted again with ENCRYPTION_SECRET."
        : "Dry run: no stored value is changed.",
    );
    this.say();

    const keyCheck: KeyCheckRow | null = await this.readKeyCheck();
    const isFinished: boolean = this.readsCheck(
      keyCheck?.keyCheck,
      this.current,
    );

    if (!(await this.checkKeys(keyCheck, isFinished))) {
      return RotationOutcome.Refused;
    }

    if (!apply) {
      await this.countRows();
      await this.reportRehashedOnUse(keyCheck);
      this.sayWhatRotatingBreaks();
      return RotationOutcome.Done;
    }

    if (
      !isFinished &&
      !this.readsCheck(keyCheck?.rotationKeyCheck, this.current)
    ) {
      await this.begin(keyCheck);
    }

    for (let walk: number = 1; walk <= MOST_WALKS; walk++) {
      const left: number = await this.walk(walk);

      if (left === 0) {
        await this.finish();
        this.say();
        await this.reportRehashedOnUse(await this.readKeyCheck());
        return RotationOutcome.Done;
      }
    }

    this.say();
    this.say(
      "Values encrypted with ENCRYPTION_SECRET_PREVIOUS were still being written, or changed while they were re-encrypted, so the database is not marked as encrypted with ENCRYPTION_SECRET yet: some OneUptime process may still run with only the previous key. Restart every OneUptime process with both keys, then run this again.",
    );
    return RotationOutcome.RunAgain;
  }

  // ---------- Which key the database is encrypted with ----------

  private readsCheck(
    checkValue: string | null | undefined,
    passphrase: Buffer | null,
  ): boolean {
    if (!checkValue || !passphrase) {
      return false;
    }

    try {
      return (
        SaltedAES.decryptStrict(checkValue, passphrase) ===
        ENCRYPTION_KEY_CHECK_TEXT
      );
    } catch {
      return false;
    }
  }

  private async readKeyCheck(): Promise<KeyCheckRow | null> {
    const row: Row | undefined = rowsOf(
      await this.options.database.query(
        `SELECT "keyCheck", "rotationKeyCheck" FROM "InstanceEncryptionKeyCheck" WHERE "_id" = $1`,
        [KEY_CHECK_ROW_ID],
      ),
    )[0];

    if (!row) {
      return null;
    }

    return {
      keyCheck: typeof row["keyCheck"] === "string" ? row["keyCheck"] : null,
      rotationKeyCheck:
        typeof row["rotationKeyCheck"] === "string"
          ? row["rotationKeyCheck"]
          : null,
    };
  }

  /*
   * Whether the keys are the database's: its key check, when it has one,
   * and a sample of its values. False, said why, when the key to rotate
   * from reads neither.
   */
  private async checkKeys(
    keyCheck: KeyCheckRow | null,
    isFinished: boolean,
  ): Promise<boolean> {
    const oldKeyName: string =
      this.previous === null
        ? "ENCRYPTION_SECRET"
        : "ENCRYPTION_SECRET_PREVIOUS";
    const oldKey: Buffer = this.previous || this.current;

    if (keyCheck?.keyCheck) {
      if (isFinished && this.previous !== null) {
        this.say(
          "The database is marked as encrypted with ENCRYPTION_SECRET: the rotation has finished, and a run walks the tables again only to re-encrypt anything still encrypted with ENCRYPTION_SECRET_PREVIOUS.",
        );
      } else if (!this.readsCheck(keyCheck.keyCheck, oldKey)) {
        this.say(
          `The database's key check (#12874) does not decrypt with ${oldKeyName}${this.previous === null ? "" : " nor with ENCRYPTION_SECRET"}: ${oldKeyName} is not the key this database was encrypted with. Set it to the value it had when the data was written (your config.env backup or your secret store). Nothing was changed.`,
        );
        return false;
      }
    }

    const sample: SampleTally | null = await this.sample(oldKey);

    if (!sample) {
      this.say("No stored value was sampled: none is encrypted yet.");
      return true;
    }

    const current: number = sample[CiphertextKey.Current];
    const previous: number =
      sample[CiphertextKey.Previous] + sample[CiphertextKey.Both];
    const neither: number = sample[CiphertextKey.Neither];
    const total: number = current + previous + neither;
    const readsOld: number = this.previous === null ? current : previous;

    this.say(
      this.previous === null
        ? `Of ${plural(total, "stored value", "stored values")} sampled, ${plural(readsOld, "decrypts", "decrypt")} with ENCRYPTION_SECRET.`
        : `Of ${plural(total, "stored value", "stored values")} sampled, ${plural(previous, "decrypts", "decrypt")} with ENCRYPTION_SECRET_PREVIOUS and ${plural(current, "is", "are")} already encrypted with ENCRYPTION_SECRET.`,
    );

    const notYetRotated: number = total - (this.previous ? current : 0);

    if (notYetRotated > 0 && readsOld === 0 && !keyCheck?.keyCheck) {
      this.say(
        `None of them decrypts with ${oldKeyName}: it is not the key this database was encrypted with. Set it to the value it had when the data was written (your config.env backup or your secret store). Nothing was changed.`,
      );
      return false;
    }

    if (neither > 0) {
      this.say(
        `${plural(neither, "value sampled decrypts", "values sampled decrypt")} with ${this.previous === null ? "no key" : "neither key"}: such values already read as empty, and stay as they are.`,
      );
    }

    return true;
  }

  // Stored values, read strictly with each key; null when none is stored.
  private async sample(oldKey: Buffer): Promise<SampleTally | null> {
    const tally: SampleTally = {
      [CiphertextKey.Current]: 0,
      [CiphertextKey.Previous]: 0,
      [CiphertextKey.Both]: 0,
      [CiphertextKey.Neither]: 0,
    };
    let sampled: number = 0;

    for (const table of this.options.tables) {
      for (const column of table.columns) {
        if (sampled >= SAMPLE_SIZE) {
          break;
        }

        if (column.metadata.type === TableColumnType.JSON) {
          continue;
        }

        const quoted: string = quoteIdentifier(column.column);
        let rows: Array<Row> = [];

        try {
          rows = await this.options.database.transaction(
            async (query: RotationQuery): Promise<Array<Row>> => {
              await query(
                `SET LOCAL statement_timeout = ${SAMPLE_STATEMENT_TIMEOUT_MS}`,
              );

              return rowsOf(
                await query(
                  `SELECT ${quoted}::text AS "value" FROM ${quoteIdentifier(table.table)} WHERE ${quoted}::text LIKE '${ENCRYPTED_VALUE_PREFIX}%' LIMIT ${SAMPLE_PER_COLUMN}`,
                ),
              );
            },
          );
        } catch {
          // A table too large to sample in time: the next one is sampled.
          continue;
        }

        for (const row of rows) {
          const value: unknown = row["value"];

          if (typeof value !== "string") {
            continue;
          }

          sampled++;

          if (this.previous === null) {
            tally[
              SaltedAES.decryptStrict(value, oldKey) === null
                ? CiphertextKey.Neither
                : CiphertextKey.Current
            ]++;
            continue;
          }

          const reading: CiphertextReading = this.readCiphertext(value);
          tally[reading.key]++;
        }
      }
    }

    return sampled === 0 ? null : tally;
  }

  private readCiphertext(ciphertext: string): CiphertextReading {
    return KeyOfCiphertext.read({
      ciphertext,
      current: this.current,
      previous: this.previous!,
    });
  }

  // ---------- The dry run's counts ----------

  private async countRows(): Promise<void> {
    let rows: number = 0;
    const lines: Array<string> = [];

    for (const table of this.options.tables) {
      const count: number = countOf(
        await this.options.database.query(
          `SELECT count(*) AS "count" FROM ${quoteIdentifier(table.table)} WHERE ${this.anyColumnSql(table)}`,
        ),
      );

      if (count > 0) {
        rows += count;
        lines.push(`  ${table.table}: ${plural(count, "row", "rows")}`);
      }
    }

    this.say();
    this.say(
      `${plural(rows, "row holds", "rows hold")} encrypted values, in ${plural(lines.length, "table", "tables")}: the rotation decrypts each value with the key that wrote it and encrypts it again with the new one.`,
    );

    for (const line of lines) {
      this.say(line);
    }
  }

  private anyColumnSql(table: RotationTable): string {
    return table.columns
      .map((column: RotationColumn): string => {
        return `${quoteIdentifier(column.column)} IS NOT NULL`;
      })
      .join(" OR ");
  }

  // ---------- Credentials kept only as a hash ----------

  /*
   * What is kept only as a hash keyed by ENCRYPTION_SECRET: listed since
   * the rotation began (EncryptionSecretPendingRehash), or all of it before
   * it does.
   */
  private async reportRehashedOnUse(
    keyCheck: KeyCheckRow | null,
  ): Promise<void> {
    const hasBegun: boolean =
      this.previous !== null &&
      this.readsCheck(keyCheck?.rotationKeyCheck, this.current);

    this.say();
    this.say(
      hasBegun
        ? "Kept only as a hash of ENCRYPTION_SECRET_PREVIOUS, and not presented since the rotation began (each is hashed again with ENCRYPTION_SECRET the first time it is, while ENCRYPTION_SECRET_PREVIOUS is set):"
        : "Kept only as a hash of the key, so they cannot be re-encrypted: while ENCRYPTION_SECRET_PREVIOUS is set, each is hashed again with the new key the first time it is presented.",
    );

    let pending: number = 0;

    for (const column of this.options.rehashedOnUse) {
      const table: string = quoteIdentifier(column.table);
      const isPending: string = hasBegun
        ? `EXISTS (SELECT 1 FROM ${quoteIdentifier(PENDING_REHASH_TABLE)} AS "pending" WHERE "pending"."credentialTable" = $1 AND "pending"."credentialColumn" = $2 AND "pending"."credentialId" = "row"."_id")`
        : storedAsHashSql(
            column.kind,
            `"row".${quoteIdentifier(column.column)}`,
          );
      const params: Array<unknown> = hasBegun
        ? [column.table, column.column]
        : [];
      const where: string = `"row"."deletedAt" IS NULL AND ${isPending}`;

      const count: number = countOf(
        await this.options.database.query(
          `SELECT count(*) AS "count" FROM ${table} AS "row" WHERE ${where}`,
          params,
        ),
      );

      if (count === 0) {
        continue;
      }

      pending += count;
      this.say(`  ${this.describeCount(column, count)}`);

      if (column.kind === RehashedOnUseKind.Password) {
        continue;
      }

      const listed: Array<Row> = rowsOf(
        await this.options.database.query(
          `SELECT "row"."_id"::text AS "id"${column.hasName ? `, "row"."name" AS "name"` : ""}${column.hasProjectId ? `, "row"."projectId"::text AS "projectId"` : ""} FROM ${table} AS "row" WHERE ${where} ORDER BY "row"."_id" LIMIT ${MOST_LISTED}`,
          params,
        ),
      );

      for (const row of listed) {
        const name: string =
          typeof row["name"] === "string" && row["name"]
            ? `"${row["name"]}" `
            : "";
        const project: string =
          typeof row["projectId"] === "string"
            ? `, project ${row["projectId"]}`
            : "";
        this.say(`    - ${name}(id ${String(row["id"])}${project})`);
      }

      if (count > listed.length) {
        this.say(`    - and ${plural(count - listed.length, "more", "more")}`);
      }
    }

    if (pending === 0) {
      this.say("  None.");
    }

    if (hasBegun) {
      this.say(
        pending === 0
          ? "Every one has been hashed again: ENCRYPTION_SECRET_PREVIOUS can be taken out once the rotation has finished."
          : "Take ENCRYPTION_SECRET_PREVIOUS out once the rotation has finished and these are presented or reissued: after that, an API key or token listed is refused, and a user listed signs in only after resetting their password.",
      );
    }
  }

  private describeCount(column: RehashedOnUseColumn, count: number): string {
    const where: string = `${column.table}.${column.column}`;

    switch (column.kind) {
      case RehashedOnUseKind.Password:
        return `${plural(count, "password", "passwords")} (${where}): a user whose password this is signs in with it, or must reset it once ENCRYPTION_SECRET_PREVIOUS is taken out`;
      case RehashedOnUseKind.ApiKey:
        return `${plural(count, "API key", "API keys")} (${where})`;
      case RehashedOnUseKind.Secret:
        return `${plural(count, "blocklist feed secret", "blocklist feed secrets")} (${where})`;
      case RehashedOnUseKind.Token:
      default:
        return `${plural(count, "token", "tokens")} (${where})`;
    }
  }

  private sayWhatRotatingBreaks(): void {
    this.say();
    this.say(WHAT_ROTATING_BREAKS);
  }

  // ---------- The rotation ----------

  /*
   * The rotation begins: the list of what is kept only as a hash
   * (EncryptionSecretPendingRehash), made anew, and the new key written
   * down as the one it rotates to - in one transaction, once, so a run
   * again leaves the list as presenting them has left it. On an install
   * older than the key check (#12874), its row is written now too, with
   * the key the sample read.
   */
  private async begin(keyCheck: KeyCheckRow | null): Promise<void> {
    await this.options.database.transaction(
      async (query: RotationQuery): Promise<void> => {
        await query(`DELETE FROM ${quoteIdentifier(PENDING_REHASH_TABLE)}`);

        for (const column of this.options.rehashedOnUse) {
          await query(
            `INSERT INTO ${quoteIdentifier(PENDING_REHASH_TABLE)} ("credentialTable", "credentialColumn", "credentialId", "version") SELECT $1, $2, "row"."_id", 1 FROM ${quoteIdentifier(column.table)} AS "row" WHERE "row"."deletedAt" IS NULL AND ${storedAsHashSql(column.kind, `"row".${quoteIdentifier(column.column)}`)}`,
            [column.table, column.column],
          );
        }

        const rotationKeyCheck: string = SaltedAES.encrypt(
          ENCRYPTION_KEY_CHECK_TEXT,
          this.current,
        );

        if (keyCheck) {
          await query(
            `UPDATE "InstanceEncryptionKeyCheck" SET "rotationKeyCheck" = $2 WHERE "_id" = $1`,
            [KEY_CHECK_ROW_ID, rotationKeyCheck],
          );
        } else {
          await query(
            `INSERT INTO "InstanceEncryptionKeyCheck" ("_id", "keyCheck", "rotationKeyCheck", "version") VALUES ($1, $2, $3, 1) ON CONFLICT ("_id") DO UPDATE SET "rotationKeyCheck" = EXCLUDED."rotationKeyCheck"`,
            [
              KEY_CHECK_ROW_ID,
              SaltedAES.encrypt(ENCRYPTION_KEY_CHECK_TEXT, this.previous!),
              rotationKeyCheck,
            ],
          );
        }
      },
    );
  }

  // Once nothing is left to re-encrypt: the database is the new key's.
  private async finish(): Promise<void> {
    await this.options.database.query(
      `INSERT INTO "InstanceEncryptionKeyCheck" ("_id", "keyCheck", "version") VALUES ($1, $2, 1) ON CONFLICT ("_id") DO UPDATE SET "keyCheck" = EXCLUDED."keyCheck"`,
      [
        KEY_CHECK_ROW_ID,
        SaltedAES.encrypt(ENCRYPTION_KEY_CHECK_TEXT, this.current),
      ],
    );

    this.say();
    this.say(
      "Done: every value ENCRYPTION_SECRET_PREVIOUS encrypted is encrypted with ENCRYPTION_SECRET, and the database is marked as encrypted with it. A OneUptime process started with only ENCRYPTION_SECRET_PREVIOUS now stops at start.",
    );
  }

  /*
   * One walk of every table. What it leaves: the values it re-encrypted and
   * the rows changed while it did - none, once the database holds nothing
   * the previous key encrypted.
   */
  private async walk(walk: number): Promise<number> {
    let left: number = 0;

    this.say();
    this.say(
      walk === 1
        ? "Re-encrypting, table by table:"
        : `Walking every table again (walk ${walk}), for anything still encrypted with ENCRYPTION_SECRET_PREVIOUS:`,
    );

    for (const table of this.options.tables) {
      const tally: TableTally = await this.rotateTable(table);

      left += tally.rotated + tally.changedMeanwhile;

      if (
        tally.rotated +
          tally.lookupHashes +
          tally.unreadable +
          tally.ambiguous +
          tally.changedMeanwhile ===
        0
      ) {
        continue;
      }

      const parts: Array<string> = [
        `${plural(tally.rotated, "value", "values")} re-encrypted`,
      ];

      if (tally.lookupHashes > 0) {
        parts.push(
          `${plural(tally.lookupHashes, "lookup hash", "lookup hashes")} made again`,
        );
      }

      if (tally.unreadable > 0) {
        parts.push(
          `${plural(tally.unreadable, "value decrypts", "values decrypt")} with neither key and ${tally.unreadable === 1 ? "stays" : "stay"} as ${tally.unreadable === 1 ? "it is" : "they are"}`,
        );
      }

      if (tally.ambiguous > 0) {
        parts.push(
          `${plural(tally.ambiguous, "value decrypts", "values decrypt")} with both keys and ${tally.ambiguous === 1 ? "stays" : "stay"} as ${tally.ambiguous === 1 ? "it is" : "they are"}`,
        );
      }

      if (tally.changedMeanwhile > 0) {
        parts.push(
          `${plural(tally.changedMeanwhile, "row", "rows")} changed while being re-encrypted, left for the next walk`,
        );
      }

      this.say(`  ${table.table}: ${parts.join(", ")}`);
    }

    if (left === 0) {
      this.say("  Nothing is left encrypted with ENCRYPTION_SECRET_PREVIOUS.");
    }

    return left;
  }

  private async rotateTable(table: RotationTable): Promise<TableTally> {
    const tally: TableTally = emptyTally();
    const selectList: string = this.selectListOf(table);
    /*
     * The last id read; null before the first batch, which starts at the
     * zero id - the one row of a table such as GlobalConfig.
     */
    let after: string | null = null;

    for (;;) {
      const rows: Array<Row> = rowsOf(
        await this.options.database.query(
          `SELECT ${selectList} FROM ${quoteIdentifier(table.table)} WHERE ${after === null ? `"_id" >= $1` : `"_id" > $1`} AND (${this.anyColumnSql(table)}) ORDER BY "_id" LIMIT ${this.batchSize}`,
          [after === null ? FIRST_ID : after],
        ),
      );

      if (rows.length === 0) {
        return tally;
      }

      after = String(rows[rows.length - 1]!["__id"]);

      const changedMeanwhile: Array<string> =
        await this.options.database.transaction(
          async (query: RotationQuery): Promise<Array<string>> => {
            const changed: Array<string> = [];

            for (const row of rows) {
              if (!(await this.rotateRow(query, table, row, tally))) {
                changed.push(String(row["__id"]));
              }
            }

            return changed;
          },
        );

      for (const id of changedMeanwhile) {
        await this.rotateRowAgain(table, id, tally);
      }
    }
  }

  private selectListOf(table: RotationTable): string {
    const columns: Array<string> = [
      `"_id"::text AS "__id"`,
      `xmin::text AS "__xmin"`,
    ];

    for (const column of table.columns) {
      columns.push(quoteIdentifier(column.column));

      if (column.lookupHashColumn) {
        columns.push(quoteIdentifier(column.lookupHashColumn));
      }
    }

    return columns.join(", ");
  }

  // A row that changed after it was read, read again: a few tries.
  private async rotateRowAgain(
    table: RotationTable,
    id: string,
    tally: TableTally,
  ): Promise<void> {
    for (let tries: number = 0; tries < MOST_TRIES_OF_A_ROW; tries++) {
      const row: Row | undefined = rowsOf(
        await this.options.database.query(
          `SELECT ${this.selectListOf(table)} FROM ${quoteIdentifier(table.table)} WHERE "_id" = $1`,
          [id],
        ),
      )[0];

      // Deleted meanwhile: nothing to re-encrypt.
      if (!row) {
        return;
      }

      const query: RotationQuery = (
        sql: string,
        params?: Array<unknown>,
      ): Promise<unknown> => {
        return this.options.database.query(sql, params);
      };

      if (await this.rotateRow(query, table, row, tally)) {
        return;
      }
    }

    tally.changedMeanwhile++;
  }

  /*
   * One row's values, the previous key's encrypted again with the current
   * one, and its lookup hashes made again - written only while the row is
   * the one read. False when it was not: it changed meanwhile.
   */
  private async rotateRow(
    query: RotationQuery,
    table: RotationTable,
    row: Row,
    tally: TableTally,
  ): Promise<boolean> {
    const sets: Array<{
      column: string;
      value: unknown;
      of: RotationColumn | null;
    }> = [];
    const counts: TableTally = emptyTally();

    for (const column of table.columns) {
      const stored: unknown = row[column.column];

      if (stored === null || stored === undefined) {
        continue;
      }

      // What the walk of the value's ciphertexts saw.
      const seen: { isChanged: boolean; keyText: string | null } = {
        isChanged: false,
        keyText: null,
      };

      const written: unknown = await EncryptedColumnValue.mapCiphertexts(
        column.metadata,
        stored,
        async (ciphertext: string): Promise<string> => {
          const reading: CiphertextReading = this.readCiphertext(ciphertext);

          switch (reading.key) {
            case CiphertextKey.Previous:
              counts.rotated++;
              seen.isChanged = true;
              seen.keyText = reading.text;
              return SaltedAES.encrypt(reading.text || "", this.current);
            case CiphertextKey.Current:
              counts.current++;
              seen.keyText = reading.text;
              return ciphertext;
            case CiphertextKey.Both:
              counts.ambiguous++;
              return ciphertext;
            case CiphertextKey.Neither:
            default:
              counts.unreadable++;
              return ciphertext;
          }
        },
      );

      if (seen.isChanged) {
        sets.push({ column: column.column, value: written, of: column });
      }

      const lookupHash: string | null = this.lookupHashOf(
        column,
        stored,
        seen.keyText,
      );

      if (
        column.lookupHashColumn &&
        lookupHash &&
        row[column.lookupHashColumn] &&
        row[column.lookupHashColumn] !== lookupHash
      ) {
        counts.lookupHashes++;
        sets.push({
          column: column.lookupHashColumn,
          value: lookupHash,
          of: null,
        });
      }
    }

    if (sets.length > 0) {
      const result: unknown = await query(
        `UPDATE ${quoteIdentifier(table.table)} SET ${sets
          .map((set: { column: string }, index: number): string => {
            return `${quoteIdentifier(set.column)} = $${index + 3}`;
          })
          .join(", ")} WHERE "_id" = $1 AND xmin = $2::xid`,
        [
          row["__id"],
          row["__xmin"],
          ...sets.map(
            (set: { value: unknown; of: RotationColumn | null }): unknown => {
              return parameterOf(set.of, set.value);
            },
          ),
        ],
      );

      if (affectedRowCount(result) === 0) {
        return false;
      }
    }

    tally.rotated += counts.rotated;
    tally.current += counts.current;
    tally.unreadable += counts.unreadable;
    tally.ambiguous += counts.ambiguous;
    tally.lookupHashes += counts.lookupHashes;

    return true;
  }

  /*
   * The lookup hash of a presented key (PresentedKey.hash) under the current
   * key: from its text, decrypted, or as written before its column was
   * encrypted. Null for none to make.
   */
  private lookupHashOf(
    column: RotationColumn,
    stored: unknown,
    keyText: string | null,
  ): string | null {
    if (!column.lookupHashColumn) {
      return null;
    }

    const text: string | null =
      keyText !== null
        ? keyText
        : typeof stored === "string" && !isEncryptedValue(stored)
          ? stored
          : null;

    if (text === null) {
      return null;
    }

    return PresentedKey.hashUnder(
      text,
      column.metadata.type,
      new ObjectID(this.options.currentSecret),
    );
  }
}
