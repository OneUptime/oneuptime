import EncryptionSecretAdoption, {
  ADOPTION_REFUSED_WHILE_ROTATING,
  AdoptionOptions,
  AdoptionOutcome,
  AdoptionResult,
} from "../../../../Server/Utils/EncryptionSecretRotation/EncryptionSecretAdoption";
import { KEY_CHECK_ROW_ID } from "../../../../Server/Utils/EncryptionSecretRotation/EncryptionSecretRotation";
import {
  RotationColumn,
  RotationTable,
} from "../../../../Server/Utils/EncryptionSecretRotation/RotationTables";
import { ENCRYPTION_KEY_CHECK_TEXT } from "../../../../Server/Utils/EncryptionKeyCheck";
import SaltedAES from "../../../../Server/Utils/SaltedAES";
import {
  ENCRYPTION_SECRET_ADOPTION_MOST_LISTED,
  ENCRYPTION_SECRET_ADOPTION_WORDS,
  UndecryptableColumn,
  UndecryptableRow,
} from "../../../../Types/InstallationHealth/EncryptionSecretAdoption";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import { describe, expect, test } from "@jest/globals";

/*
 * MAKING ENCRYPTION_SECRET THE DATABASE'S KEY, WHEN THE KEY THE DATA WAS
 * WRITTEN WITH IS LOST FOR GOOD (#13026).
 *
 * Over a database an installation wrote with a key that is gone: the key
 * check is written again with the key OneUptime runs with, the rotation's
 * half of it cleared, and every stored value that key does not decrypt is
 * listed - by table, column and row - so the admin knows which credentials
 * to enter again. A dry run, a key that already is the database's and a
 * rotation under way change nothing.
 */

const LOST_SECRET: string = "the key the data was written with, lost";
const CURRENT_SECRET: string = "the key OneUptime runs with now";

function encryptWith(text: string, secret: string): string {
  return SaltedAES.encrypt(text, SaltedAES.passphraseOf(secret));
}

// Ids sort as Postgres sorts uuids: by their text.
function idOf(index: number): string {
  return `00000000-0000-0000-0000-${String(index).padStart(12, "0")}`;
}

type Row = Record<string, unknown>;

// What the fake reads of each statement.
const WRITE_STATEMENT: RegExp = /^\s*(INSERT|UPDATE|DELETE)/i;
const TABLE_READ: RegExp = /FROM "([^"]+)"/;
const AFTER_AN_ID: RegExp = /"_id" > \$1/;
const BATCH_LIMIT: RegExp = /LIMIT (\d+)/;

interface Query {
  sql: string;
  params: Array<unknown>;
}

/*
 * The statements adopting runs, against tables in memory: the key check's
 * row, and each table's rows by id.
 */
class FakeDatabase {
  public keyCheck: {
    keyCheck: string | null;
    rotationKeyCheck: string | null;
  } | null;
  public readonly queries: Array<Query> = [];
  private readonly tables: Record<string, Array<Row>>;

  public constructor(data: {
    keyCheck?: string | null | undefined;
    rotationKeyCheck?: string | null | undefined;
    tables?: Record<string, Array<Row>> | undefined;
  }) {
    this.keyCheck =
      data.keyCheck === undefined
        ? null
        : {
            keyCheck: data.keyCheck,
            rotationKeyCheck: data.rotationKeyCheck || null,
          };
    this.tables = data.tables || {};
  }

  public get writes(): Array<Query> {
    return this.queries.filter((query: Query): boolean => {
      return WRITE_STATEMENT.test(query.sql);
    });
  }

  public readonly query: (
    sql: string,
    params?: Array<unknown>,
  ) => Promise<unknown> = async (
    sql: string,
    params: Array<unknown> = [],
  ): Promise<unknown> => {
    this.queries.push({ sql, params });

    if (sql.startsWith(`SELECT "keyCheck" FROM "InstanceEncryptionKeyCheck"`)) {
      expect(params).toEqual([KEY_CHECK_ROW_ID]);

      return this.keyCheck ? [{ keyCheck: this.keyCheck.keyCheck }] : [];
    }

    if (sql.startsWith(`INSERT INTO "InstanceEncryptionKeyCheck"`)) {
      expect(params[0]).toBe(KEY_CHECK_ROW_ID);
      expect(sql).toContain(`"rotationKeyCheck" = NULL`);
      this.keyCheck = {
        keyCheck: params[1] as string,
        rotationKeyCheck: null,
      };

      return [];
    }

    const table: string = TABLE_READ.exec(sql)![1]!;
    const isAfter: boolean = AFTER_AN_ID.test(sql);
    const limit: number = Number(BATCH_LIMIT.exec(sql)![1]);
    const notNull: Array<string> = Array.from(
      sql.matchAll(/"([^"]+)" IS NOT NULL/g),
      (match: RegExpMatchArray): string => {
        return match[1]!;
      },
    );
    const selected: Array<string> = Array.from(
      sql
        .slice(sql.indexOf("SELECT ") + 7, sql.indexOf(" FROM "))
        .matchAll(/"([^"]+)"(?:::text AS "([^"]+)")?/g),
      (match: RegExpMatchArray): string => {
        return match[2] ? `${match[1]}>${match[2]}` : match[1]!;
      },
    );

    return (this.tables[table] || [])
      .filter((row: Row): boolean => {
        const id: string = String(row["_id"]);
        const from: string = String(params[0]);

        return (
          (isAfter ? id > from : id >= from) &&
          notNull.some((column: string): boolean => {
            return row[column] !== null && row[column] !== undefined;
          })
        );
      })
      .sort((a: Row, b: Row): number => {
        return String(a["_id"]).localeCompare(String(b["_id"]));
      })
      .slice(0, limit)
      .map((row: Row): Row => {
        const out: Row = {};

        for (const entry of selected) {
          const [column, alias] = entry.split(">");

          out[alias || column!] =
            row[column!] === null || row[column!] === undefined
              ? null
              : alias
                ? String(row[column!])
                : row[column!];
        }

        return out;
      });
  };

  public readonly transaction: <T>(
    work: (
      query: (sql: string, params?: Array<unknown>) => Promise<unknown>,
    ) => Promise<T>,
  ) => Promise<T> = async <T>(
    work: (
      query: (sql: string, params?: Array<unknown>) => Promise<unknown>,
    ) => Promise<T>,
  ): Promise<T> => {
    return await work(this.query);
  };
}

function columnOf(column: string): RotationColumn {
  return {
    property: column,
    column: column,
    metadata: { type: TableColumnType.VeryLongText, encrypted: true },
    lookupHashColumn: null,
  };
}

// An SMTP config: a name, a project, and its password encrypted.
const SMTP_TABLE: RotationTable = {
  table: "ProjectSMTPConfig",
  columns: [columnOf("password")],
  nameColumn: "name",
  projectIdColumn: "projectId",
};

// A table with neither a name nor a project: its rows are listed by id.
const GLOBAL_TABLE: RotationTable = {
  table: "GlobalConfig",
  columns: [columnOf("smtpPassword"), columnOf("twilioAuthToken")],
};

async function adopt(
  database: FakeDatabase,
  options: Partial<AdoptionOptions> = {},
): Promise<{ result: AdoptionResult; lines: Array<string> }> {
  const lines: Array<string> = [];

  const result: AdoptionResult = await EncryptionSecretAdoption.run({
    database: database,
    tables: [SMTP_TABLE, GLOBAL_TABLE],
    apply: true,
    currentSecret: CURRENT_SECRET,
    previousSecret: null,
    output: (line: string): void => {
      lines.push(line);
    },
    ...options,
  });

  return { result, lines };
}

function readsWith(
  value: string | null | undefined,
  secret: string,
): string | null {
  return value
    ? SaltedAES.decryptStrict(value, SaltedAES.passphraseOf(secret))
    : null;
}

describe("EncryptionSecretAdoption", () => {
  test("makes a key the data was not written with the database's: the key check written with it, the rotation's half cleared, and each value it does not decrypt listed by table, column and row", async () => {
    const database: FakeDatabase = new FakeDatabase({
      keyCheck: encryptWith(ENCRYPTION_KEY_CHECK_TEXT, LOST_SECRET),
      rotationKeyCheck: encryptWith(ENCRYPTION_KEY_CHECK_TEXT, LOST_SECRET),
      tables: {
        ProjectSMTPConfig: [
          {
            _id: idOf(1),
            name: "Mail relay",
            projectId: idOf(900),
            password: encryptWith("smtp-password", LOST_SECRET),
          },
          // Entered again since OneUptime started with this key.
          {
            _id: idOf(2),
            name: "Entered again",
            projectId: idOf(900),
            password: encryptWith("new-password", CURRENT_SECRET),
          },
          // No password at all.
          {
            _id: idOf(3),
            name: "No password",
            projectId: idOf(900),
            password: null,
          },
        ],
        GlobalConfig: [
          {
            _id: idOf(10),
            smtpPassword: encryptWith("global-smtp", LOST_SECRET),
            twilioAuthToken: encryptWith("twilio-token", LOST_SECRET),
          },
        ],
      },
    });

    const { result, lines } = await adopt(database);

    expect(result).toEqual({
      outcome: AdoptionOutcome.Done,
      refusal: null,
      wasTheKey: false,
      isWritten: true,
      isComplete: true,
      undecryptable: [
        {
          table: "ProjectSMTPConfig",
          column: "password",
          count: 1,
          rows: [{ id: idOf(1), name: "Mail relay", projectId: idOf(900) }],
        },
        {
          table: "GlobalConfig",
          column: "smtpPassword",
          count: 1,
          rows: [{ id: idOf(10) }],
        },
        {
          table: "GlobalConfig",
          column: "twilioAuthToken",
          count: 1,
          rows: [{ id: idOf(10) }],
        },
      ],
    });

    // OneUptime started with this key reads the check from now on, and no rotation's.
    expect(readsWith(database.keyCheck?.keyCheck, CURRENT_SECRET)).toBe(
      ENCRYPTION_KEY_CHECK_TEXT,
    );
    expect(readsWith(database.keyCheck?.keyCheck, LOST_SECRET)).toBeNull();
    expect(database.keyCheck?.rotationKeyCheck).toBeNull();
    // Nothing stored is changed but the key check.
    expect(database.writes).toHaveLength(1);

    expect(lines).toContain(
      "ENCRYPTION_SECRET is now the key this database is encrypted with: OneUptime checks it at every start from now on, and a OneUptime started with any other key stops.",
    );
    expect(lines).toContain(ENCRYPTION_SECRET_ADOPTION_WORDS.listed);
    expect(lines).toContain("  ProjectSMTPConfig.password: 1 value");
    expect(lines).toContain(
      `    - "Mail relay" (id ${idOf(1)}, project ${idOf(900)})`,
    );
    expect(lines).toContain(`    - (id ${idOf(10)})`);
    expect(lines).toContain(ENCRYPTION_SECRET_ADOPTION_WORDS.hashedOnly);
    // What it says never holds a stored value, nor a key.
    expect(lines.join("\n")).not.toMatch(
      /U2FsdGVkX1|smtp-password|twilio-token/,
    );
  });

  test("a database with no key check yet gets one too", async () => {
    const database: FakeDatabase = new FakeDatabase({});

    const { result } = await adopt(database, { tables: [] });

    expect(result.isWritten).toBe(true);
    expect(result.undecryptable).toEqual([]);
    expect(readsWith(database.keyCheck?.keyCheck, CURRENT_SECRET)).toBe(
      ENCRYPTION_KEY_CHECK_TEXT,
    );
  });

  test("a dry run writes nothing, says whether the database has a key check, and lists the same", async () => {
    const lostCheck: string = encryptWith(
      ENCRYPTION_KEY_CHECK_TEXT,
      LOST_SECRET,
    );
    const database: FakeDatabase = new FakeDatabase({
      keyCheck: lostCheck,
      tables: {
        ProjectSMTPConfig: [
          {
            _id: idOf(1),
            name: "Mail relay",
            projectId: idOf(900),
            password: encryptWith("smtp-password", LOST_SECRET),
          },
        ],
      },
    });

    const { result, lines } = await adopt(database, { apply: false });

    expect(result.outcome).toBe(AdoptionOutcome.Done);
    expect(result.isWritten).toBe(false);
    expect(result.wasTheKey).toBe(false);
    expect(
      result.undecryptable.map((column: UndecryptableColumn): number => {
        return column.count;
      }),
    ).toEqual([1]);
    expect(database.writes).toEqual([]);
    expect(database.keyCheck?.keyCheck).toBe(lostCheck);
    expect(lines[0]).toBe(
      "Dry run: nothing is changed. ENCRYPTION_SECRET is not the key this database is encrypted with. With --apply, it is made the database's key.",
    );

    const empty: FakeDatabase = new FakeDatabase({});

    expect((await adopt(empty, { apply: false, tables: [] })).lines[0]).toBe(
      "Dry run: nothing is changed. The database has no key check yet. With --apply, ENCRYPTION_SECRET is made its key.",
    );
    expect(empty.writes).toEqual([]);
  });

  test("a key that already is the database's changes nothing, and still lists what it does not decrypt", async () => {
    const check: string = encryptWith(
      ENCRYPTION_KEY_CHECK_TEXT,
      CURRENT_SECRET,
    );
    const database: FakeDatabase = new FakeDatabase({
      keyCheck: check,
      tables: {
        GlobalConfig: [
          {
            _id: idOf(10),
            smtpPassword: encryptWith("global-smtp", LOST_SECRET),
            twilioAuthToken: null,
          },
        ],
      },
    });

    const { result, lines } = await adopt(database);

    expect(result.wasTheKey).toBe(true);
    expect(result.isWritten).toBe(false);
    expect(database.writes).toEqual([]);
    expect(database.keyCheck?.keyCheck).toBe(check);
    expect(result.undecryptable).toEqual([
      {
        table: "GlobalConfig",
        column: "smtpPassword",
        count: 1,
        rows: [{ id: idOf(10) }],
      },
    ]);
    expect(lines[0]).toBe(
      "ENCRYPTION_SECRET already is the key this database is encrypted with: there is nothing to adopt, and nothing was changed.",
    );
  });

  test("is refused while ENCRYPTION_SECRET_PREVIOUS is set: a rotation marks the database as the new key's itself, so nothing is read or written", async () => {
    const database: FakeDatabase = new FakeDatabase({
      keyCheck: encryptWith(ENCRYPTION_KEY_CHECK_TEXT, LOST_SECRET),
    });

    const { result, lines } = await adopt(database, {
      previousSecret: LOST_SECRET,
    });

    expect(result).toEqual({
      outcome: AdoptionOutcome.Refused,
      refusal: ADOPTION_REFUSED_WHILE_ROTATING,
      wasTheKey: false,
      isWritten: false,
      undecryptable: [],
      isComplete: true,
    });
    expect(database.queries).toEqual([]);
    expect(lines).toEqual([ADOPTION_REFUSED_WHILE_ROTATING]);
  });

  test("reads every row in batches, counts them all, and lists the first of them by id", async () => {
    const count: number = ENCRYPTION_SECRET_ADOPTION_MOST_LISTED + 70;
    const rows: Array<Row> = Array.from(
      { length: count },
      (_: unknown, index: number): Row => {
        return {
          _id: idOf(count - index),
          name: `Config ${count - index}`,
          projectId: idOf(900),
          password: encryptWith(`password-${index}`, LOST_SECRET),
        };
      },
    );
    const database: FakeDatabase = new FakeDatabase({
      keyCheck: encryptWith(ENCRYPTION_KEY_CHECK_TEXT, LOST_SECRET),
      tables: { ProjectSMTPConfig: rows },
    });

    const { result, lines } = await adopt(database, {
      tables: [SMTP_TABLE],
      batchSize: 7,
    });

    expect(result.isComplete).toBe(true);
    expect(result.undecryptable).toHaveLength(1);
    expect(result.undecryptable[0]!.count).toBe(count);
    expect(
      result.undecryptable[0]!.rows.map((row: UndecryptableRow): string => {
        return row.id;
      }),
    ).toEqual(
      Array.from(
        { length: ENCRYPTION_SECRET_ADOPTION_MOST_LISTED },
        (_: unknown, index: number): string => {
          return idOf(index + 1);
        },
      ),
    );
    expect(lines).toContain(`  ProjectSMTPConfig.password: ${count} values`);
    expect(lines).toContain("    - and 70 more");

    // Each batch starts after the last id of the one before.
    const reads: Array<Query> = database.queries.filter(
      (query: Query): boolean => {
        return query.sql.includes(`FROM "ProjectSMTPConfig"`);
      },
    );

    expect(reads).toHaveLength(Math.ceil(count / 7) + 1);
    expect(reads[0]!.sql).toContain(`"_id" >= $1`);
    expect(reads[1]!.sql).toContain(`"_id" > $1`);
    expect(reads[1]!.params).toEqual([idOf(7)]);
  });

  test("lists neither an empty text the key wrote nor a value stored before its column was encrypted", async () => {
    const database: FakeDatabase = new FakeDatabase({
      keyCheck: encryptWith(ENCRYPTION_KEY_CHECK_TEXT, LOST_SECRET),
      tables: {
        ProjectSMTPConfig: [
          {
            _id: idOf(1),
            name: "Empty",
            projectId: idOf(900),
            password: encryptWith("", CURRENT_SECRET),
          },
          {
            _id: idOf(2),
            name: "Plain",
            projectId: idOf(900),
            password: "a password from before the column was encrypted",
          },
        ],
      },
    });

    const { result, lines } = await adopt(database, { tables: [SMTP_TABLE] });

    expect(result.undecryptable).toEqual([]);
    expect(result.isComplete).toBe(true);
    expect(lines).toContain(ENCRYPTION_SECRET_ADOPTION_WORDS.allDecrypt);
  });

  test("stops reading at its time, between batches, and says there may be more", async () => {
    let clock: number = 0;
    const database: FakeDatabase = new FakeDatabase({
      keyCheck: encryptWith(ENCRYPTION_KEY_CHECK_TEXT, LOST_SECRET),
      tables: {
        ProjectSMTPConfig: Array.from(
          { length: 20 },
          (_: unknown, index: number): Row => {
            return {
              _id: idOf(index + 1),
              name: `Config ${index + 1}`,
              projectId: idOf(900),
              password: encryptWith("smtp-password", LOST_SECRET),
            };
          },
        ),
      },
    });

    const { result, lines } = await adopt(database, {
      batchSize: 5,
      readForMs: 1000,
      // Each look at the clock is 400 ms later: two batches fit.
      now: (): number => {
        clock += 400;
        return clock;
      },
    });

    // The key check is written all the same: the reading only lists.
    expect(result.isWritten).toBe(true);
    expect(result.isComplete).toBe(false);
    expect(result.undecryptable).toEqual([
      expect.objectContaining({
        table: "ProjectSMTPConfig",
        column: "password",
        count: 10,
      }),
    ]);
    expect(lines).toContain(
      "The reading stopped at its time, so there may be more: the dry run in a terminal reads them all.",
    );
    expect(lines).not.toContain(ENCRYPTION_SECRET_ADOPTION_WORDS.allDecrypt);
  });
});
