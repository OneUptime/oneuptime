import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../Server/Utils/Logger");

import Encryption from "../../../../Server/Utils/Encryption";
import EncryptionKeyCheck, {
  ENCRYPTION_KEY_CHECK_TEXT,
} from "../../../../Server/Utils/EncryptionKeyCheck";
import RotationEnd, {
  RotationEndOutcome,
  RotationEndResult,
  rotationEndedLine,
} from "../../../../Server/Utils/EncryptionSecretRotation/RotationEnd";
import { redactLogString } from "../../../../Server/Utils/LogRedaction";
import logger from "../../../../Server/Utils/Logger";
import SaltedAES from "../../../../Server/Utils/SaltedAES";
import { DataSource } from "typeorm";

/*
 * A rotation of ENCRYPTION_SECRET ends with its old key (#13025): when
 * OneUptime starts without ENCRYPTION_SECRET_PREVIOUS once the rotation has
 * finished - the key check and the rotation's both under ENCRYPTION_SECRET -
 * its list of credentials still to hash again is emptied and the rotation's
 * key check cleared, in one transaction, and the log says how many were
 * left. Never while ENCRYPTION_SECRET_PREVIOUS is set, never before the
 * rotation has finished, never for a rotation to another key; a process that
 * ends it too, or a rotation that begins meanwhile, is left as it left them.
 * Against a recorded database that commits and rolls back.
 */

const ROW_ID: string = "00000000-0000-0000-0000-000000000000";
const OLD_KEY: string = "the key the rotation replaced";
const OTHER_KEY: string = "the key a later rotation goes to";

interface KeyCheckRow {
  keyCheck: string | null;
  rotationKeyCheck: string | null;
}

interface RecordedQuery {
  sql: string;
  parameters: Array<unknown>;
}

interface FakeDatabase {
  // The key check's row, as committed; null without one.
  row: KeyCheckRow | null;
  // How many rows the rotation's list holds, as committed.
  pending: number;
  // What another process commits after this one read the row.
  meanwhile?: ((db: FakeDatabase) => void) | undefined;
  fails?: "read" | "delete" | "update" | undefined;
  queries: Array<RecordedQuery>;
  commits: number;
  rollbacks: number;
  releases: number;
}

function checkWith(secret: string): string {
  return SaltedAES.encrypt(
    ENCRYPTION_KEY_CHECK_TEXT,
    SaltedAES.passphraseOf(secret),
  );
}

function database(data: Partial<FakeDatabase>): FakeDatabase {
  return {
    row: null,
    pending: 0,
    queries: [],
    commits: 0,
    rollbacks: 0,
    releases: 0,
    ...data,
  };
}

function failure(): Error {
  return new Error(
    'could not serialize access near "U2FsdGVkX1+a/stored=" in "EncryptionSecretPendingRehash"',
  );
}

function dataSourceOf(db: FakeDatabase): DataSource {
  let staged: { row: KeyCheckRow | null; pending: number } | null = null;

  const dataSource: unknown = {
    query: async (
      sql: string,
      parameters: Array<unknown> = [],
    ): Promise<Array<KeyCheckRow>> => {
      db.queries.push({ sql, parameters });

      if (db.fails === "read") {
        throw failure();
      }

      const rows: Array<KeyCheckRow> = db.row ? [{ ...db.row }] : [];

      db.meanwhile?.(db);

      return rows;
    },
    createQueryRunner: (): unknown => {
      return {
        connect: async (): Promise<void> => {},
        release: async (): Promise<void> => {
          db.releases++;
        },
        get isTransactionActive(): boolean {
          return staged !== null;
        },
        startTransaction: async (): Promise<void> => {
          staged = {
            row: db.row ? { ...db.row } : null,
            pending: db.pending,
          };
        },
        commitTransaction: async (): Promise<void> => {
          db.row = staged!.row;
          db.pending = staged!.pending;
          staged = null;
          db.commits++;
        },
        rollbackTransaction: async (): Promise<void> => {
          staged = null;
          db.rollbacks++;
        },
        query: async (
          sql: string,
          parameters: Array<unknown> = [],
        ): Promise<Array<{ count: string }>> => {
          db.queries.push({ sql, parameters });

          if (sql.includes(`DELETE FROM "EncryptionSecretPendingRehash"`)) {
            if (db.fails === "delete") {
              throw failure();
            }

            const removed: number = staged!.pending;
            staged!.pending = 0;

            return [{ count: String(removed) }];
          }

          if (sql.includes(`UPDATE "InstanceEncryptionKeyCheck"`)) {
            if (db.fails === "update") {
              throw failure();
            }

            const row: KeyCheckRow | null = staged!.row;

            if (
              row !== null &&
              parameters[0] === ROW_ID &&
              row.rotationKeyCheck === parameters[1]
            ) {
              row.rotationKeyCheck = null;
              return [{ count: "1" }];
            }

            return [{ count: "0" }];
          }

          throw new Error(`unexpected query: ${sql}`);
        },
      };
    },
  };

  return dataSource as DataSource;
}

async function endIfOver(db: FakeDatabase): Promise<RotationEndResult> {
  return await RotationEnd.endIfOver({
    dataSource: dataSourceOf(db),
    keyCheckRowId: ROW_ID,
  });
}

type RecordedCalls = { mock: { calls: Array<Array<unknown>> } };

function loggedAt(level: "warn" | "info"): Array<string> {
  return (logger[level] as unknown as RecordedCalls).mock.calls.map(
    (call: Array<unknown>): string => {
      return String(call[0]);
    },
  );
}

let checkOfThisKey: string;
let rotationCheckOfThisKey: string;

beforeEach(async () => {
  // ENCRYPTION_SECRET's: what finish() and begin() wrote with the new key.
  checkOfThisKey = await EncryptionKeyCheck.makeCheckValue();
  rotationCheckOfThisKey = await EncryptionKeyCheck.makeCheckValue();
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("a rotation that has finished, with ENCRYPTION_SECRET_PREVIOUS taken out", () => {
  test("the list is emptied and the rotation's key check cleared, in one transaction, and the log says how many were left", async () => {
    const db: FakeDatabase = database({
      row: {
        keyCheck: checkOfThisKey,
        rotationKeyCheck: rotationCheckOfThisKey,
      },
      pending: 3,
    });

    expect(await endIfOver(db)).toEqual({
      outcome: RotationEndOutcome.Ended,
      removed: 3,
    });

    expect(db.pending).toBe(0);
    expect(db.row).toEqual({
      keyCheck: checkOfThisKey,
      rotationKeyCheck: null,
    });
    expect(db.commits).toBe(1);
    expect(db.rollbacks).toBe(0);
    expect(db.releases).toBe(1);

    expect(
      db.queries.map((query: RecordedQuery): string => {
        return query.sql;
      }),
    ).toEqual([
      `SELECT "keyCheck", "rotationKeyCheck" FROM "InstanceEncryptionKeyCheck" WHERE "_id" = $1`,
      `WITH "removed" AS (DELETE FROM "EncryptionSecretPendingRehash" RETURNING 1) SELECT count(*) AS "count" FROM "removed"`,
      `WITH "ended" AS (UPDATE "InstanceEncryptionKeyCheck" SET "rotationKeyCheck" = NULL WHERE "_id" = $1 AND "rotationKeyCheck" = $2 RETURNING 1) SELECT count(*) AS "count" FROM "ended"`,
    ]);
    expect(db.queries[2]?.parameters).toEqual([ROW_ID, rotationCheckOfThisKey]);

    expect(loggedAt("warn")).toEqual([rotationEndedLine(3)]);
    expect(loggedAt("warn")[0]).toContain(
      "The rotation of ENCRYPTION_SECRET has ended, as OneUptime started without ENCRYPTION_SECRET_PREVIOUS once it had finished. 3 passwords, API keys or tokens it listed as not presented since it began may still be hashed with the key it replaced: from now on, an API key or token among them is refused, and a user among them signs in only after resetting their password.",
    );
    expect(loggedAt("info")).toEqual([]);
  });

  test("with nothing left on the list, it ends all the same, and says so at info", async () => {
    const db: FakeDatabase = database({
      row: {
        keyCheck: checkOfThisKey,
        rotationKeyCheck: rotationCheckOfThisKey,
      },
      pending: 0,
    });

    expect(await endIfOver(db)).toEqual({
      outcome: RotationEndOutcome.Ended,
      removed: 0,
    });
    expect(db.row?.rotationKeyCheck).toBeNull();
    expect(loggedAt("info")).toEqual([
      "The rotation of ENCRYPTION_SECRET has ended, as OneUptime started without ENCRYPTION_SECRET_PREVIOUS once it had finished. Every password, API key and token it listed had been hashed again with ENCRYPTION_SECRET.",
    ]);
    expect(loggedAt("warn")).toEqual([]);
  });

  test("what it logs keeps every word through the log's redaction, and names no stored value", () => {
    for (const removed of [0, 1, 2, 12345]) {
      const line: string = rotationEndedLine(removed);

      expect(redactLogString(line)).toBe(line);
      expect(line).not.toContain("U2FsdGVkX1");
    }

    expect(rotationEndedLine(1)).toContain(
      " 1 password, API key or token it listed as not presented since it began may still be hashed",
    );
    expect(rotationEndedLine(12345)).toContain(
      " 12,345 passwords, API keys or tokens it listed",
    );
  });
});

describe("when the list stays", () => {
  test("never while ENCRYPTION_SECRET_PREVIOUS is set: nothing is read, nothing written", async () => {
    jest.spyOn(Encryption, "getPreviousSecret").mockReturnValue(OLD_KEY);

    const db: FakeDatabase = database({
      row: {
        keyCheck: checkOfThisKey,
        rotationKeyCheck: rotationCheckOfThisKey,
      },
      pending: 3,
    });

    expect(await endIfOver(db)).toEqual({
      outcome: RotationEndOutcome.PreviousKeySet,
    });
    expect(db.queries).toEqual([]);
    expect(db.pending).toBe(3);
    expect(db.row?.rotationKeyCheck).toBe(rotationCheckOfThisKey);
    expect(loggedAt("warn")).toEqual([]);
    expect(loggedAt("info")).toEqual([]);
  });

  test("nor before the rotation has finished, for a rotation to another key, or with none written down: only the row is read", async () => {
    const rows: Array<KeyCheckRow | null> = [
      // Not finished: the key check is still the old key's.
      {
        keyCheck: checkWith(OLD_KEY),
        rotationKeyCheck: rotationCheckOfThisKey,
      },
      // A rotation from this key to another, begun.
      { keyCheck: checkOfThisKey, rotationKeyCheck: checkWith(OTHER_KEY) },
      // No rotation, or one that has ended already.
      { keyCheck: checkOfThisKey, rotationKeyCheck: null },
      // No key check at all.
      null,
    ];

    for (const row of rows) {
      const db: FakeDatabase = database({ row, pending: 3 });

      expect(await endIfOver(db)).toEqual({
        outcome: RotationEndOutcome.NothingToEnd,
      });
      expect(db.queries).toHaveLength(1);
      expect(db.pending).toBe(3);
      expect(db.row).toEqual(row);
      expect(db.commits + db.rollbacks).toBe(0);
    }

    expect(loggedAt("warn")).toEqual([]);
    expect(loggedAt("info")).toEqual([]);
  });

  test("another process ended it first: rolled back, said once, by that process", async () => {
    const db: FakeDatabase = database({
      row: {
        keyCheck: checkOfThisKey,
        rotationKeyCheck: rotationCheckOfThisKey,
      },
      pending: 3,
      meanwhile: (other: FakeDatabase): void => {
        other.row!.rotationKeyCheck = null;
        other.pending = 0;
      },
    });

    expect(await endIfOver(db)).toEqual({
      outcome: RotationEndOutcome.EndedElsewhere,
    });
    expect(db.rollbacks).toBe(1);
    expect(db.commits).toBe(0);
    expect(db.releases).toBe(1);
    expect(loggedAt("warn")).toEqual([]);
    expect(loggedAt("info")).toEqual([]);
  });

  test("a rotation that began meanwhile keeps the list it made", async () => {
    const nextRotation: string = checkWith(OTHER_KEY);
    const db: FakeDatabase = database({
      row: {
        keyCheck: checkOfThisKey,
        rotationKeyCheck: rotationCheckOfThisKey,
      },
      pending: 3,
      meanwhile: (other: FakeDatabase): void => {
        other.row!.rotationKeyCheck = nextRotation;
        other.pending = 5;
      },
    });

    expect(await endIfOver(db)).toEqual({
      outcome: RotationEndOutcome.EndedElsewhere,
    });
    expect(db.pending).toBe(5);
    expect(db.row?.rotationKeyCheck).toBe(nextRotation);
    expect(db.rollbacks).toBe(1);
  });

  test("a statement that fails: said without any stored value, never thrown, rolled back, and tried again at the next start", async () => {
    for (const fails of ["update", "delete"] as const) {
      const db: FakeDatabase = database({
        row: {
          keyCheck: checkOfThisKey,
          rotationKeyCheck: rotationCheckOfThisKey,
        },
        pending: 3,
        fails,
      });

      expect(await endIfOver(db)).toEqual({
        outcome: RotationEndOutcome.Failed,
      });
      expect(db.pending).toBe(3);
      expect(db.row?.rotationKeyCheck).toBe(rotationCheckOfThisKey);
      expect(db.rollbacks).toBe(1);
      expect(db.releases).toBe(1);
    }

    const read: FakeDatabase = database({ fails: "read" });

    expect(await endIfOver(read)).toEqual({
      outcome: RotationEndOutcome.Failed,
    });

    expect(loggedAt("warn")).toHaveLength(3);

    for (const line of loggedAt("warn")) {
      expect(line).not.toContain("U2FsdGVkX1");
      expect(line).toContain("[ciphertext]");
      expect(line).toMatch(/at its next start\.$/);
      expect(redactLogString(line)).toBe(line);
    }
  });
});
