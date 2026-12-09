import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../Server/Utils/Logger");

import Entities from "../../../Models/DatabaseModels/Index";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import GlobalConfig from "../../../Models/DatabaseModels/GlobalConfig";
import InstanceEncryptionKeyCheck from "../../../Models/DatabaseModels/InstanceEncryptionKeyCheck";
import MonitorSecret from "../../../Models/DatabaseModels/MonitorSecret";
import ProjectSmtpConfig from "../../../Models/DatabaseModels/ProjectSmtpConfig";
import Project from "../../../Models/DatabaseModels/Project";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import {
  EncryptionSecretMismatchError,
  INSTANCE_ENCRYPTION_KEY_CHECK_ROW_ID,
  KEY_CHECK_SAMPLE_FIRST_TABLES,
  KEY_CHECK_SAMPLE_SIZE,
  KeyCheckSampleColumn,
  Service,
} from "../../../Server/Services/InstanceEncryptionKeyCheckService";
import Encryption from "../../../Server/Utils/Encryption";
import EncryptionKeyCheck, {
  ENCRYPTION_KEY_CHECK_TEXT,
  EncryptionKeyCheckResult,
  EncryptionKeyCheckVerdict,
} from "../../../Server/Utils/EncryptionKeyCheck";
import RotationEnd, {
  RotationEndOutcome,
} from "../../../Server/Utils/EncryptionSecretRotation/RotationEnd";
import logger from "../../../Server/Utils/Logger";
import SaltedAES from "../../../Server/Utils/SaltedAES";
import { getTableColumnNames } from "../../../Types/Database/TableColumn";
import TableColumnType from "../../../Types/Database/TableColumnType";
import fs from "fs";
import path from "path";

/*
 * Whether ENCRYPTION_SECRET is the key this database was encrypted with, as
 * every App process and the migrate Job ask it at boot, and the Health page
 * asks it live (#12874), against a recorded database:
 *
 *   - a stored check the key reads: one query, one decrypt, nothing written;
 *   - one it does not read: the boot stops with the issue's line, unless
 *     ALLOW_ENCRYPTION_SECRET_MISMATCH;
 *   - none stored, an installation older than the check: a sample of
 *     ciphertexts, each read strictly; the check is written - insert unless
 *     stored, then read back - only when every value reads, so a key that
 *     is already wrong is never written down as right; a process that loses
 *     the race reads the winner's check;
 *   - Postgres or the table it cannot read: said, never taken for a match.
 */

const OTHER_KEY: string = "the key another installation used";

function encryptWith(text: string, secret: string): string {
  return SaltedAES.encrypt(text, SaltedAES.passphraseOf(secret));
}

interface RecordedQuery {
  sql: string;
  parameters: Array<unknown>;
}

interface FakeDatabase {
  // What the InstanceEncryptionKeyCheck row holds, or null without one.
  storedCheck: string | null;
  // A check another process stores first, while this one inserts.
  storedByAnotherProcess?: string | undefined;
  // "Table.column" -> the values stored there.
  values: Record<string, Array<string>>;
  // Every query to the check's table fails so.
  checkTableFails?: Error | undefined;
  // "Table.column" whose sample query fails.
  sampleFails?: Array<string> | undefined;
  isConnected?: boolean | undefined;
  queries: Array<RecordedQuery>;
  sampleQueries: Array<string>;
  rollbacks: number;
  releases: number;
}

const SAMPLE_QUERY: RegExp =
  /^SELECT "([^"]+)"::text AS "value" FROM "([^"]+)" WHERE "[^"]+"::text LIKE 'U2FsdGVkX1%' LIMIT (\d+)$/;

function entityOf(model: { new (): BaseModel }): unknown {
  return {
    target: model,
    tableName: new model().tableName,
    findColumnWithPropertyName: (name: string): unknown => {
      return { databaseName: name };
    },
  };
}

function connect(database: FakeDatabase): void {
  let isTransactionActive: boolean = false;

  const dataSource: unknown = {
    isInitialized: database.isConnected !== false,
    entityMetadatas: [GlobalConfig, ProjectSmtpConfig, MonitorSecret, Project]
      .map(entityOf)
      .reverse(),
    query: async (
      sql: string,
      parameters: Array<unknown> = [],
    ): Promise<Array<Record<string, unknown>>> => {
      database.queries.push({ sql, parameters });

      if (database.checkTableFails) {
        throw database.checkTableFails;
      }

      if (sql.trim().startsWith("INSERT")) {
        if (database.storedCheck === null) {
          database.storedCheck =
            database.storedByAnotherProcess || (parameters[1] as string);
        }

        return [];
      }

      return database.storedCheck === null
        ? []
        : [{ keyCheck: database.storedCheck }];
    },
    createQueryRunner: (): unknown => {
      return {
        connect: async (): Promise<void> => {},
        release: async (): Promise<void> => {
          database.releases++;
        },
        get isTransactionActive(): boolean {
          return isTransactionActive;
        },
        startTransaction: async (): Promise<void> => {
          isTransactionActive = true;
        },
        commitTransaction: async (): Promise<void> => {
          isTransactionActive = false;
        },
        rollbackTransaction: async (): Promise<void> => {
          isTransactionActive = false;
          database.rollbacks++;
        },
        query: async (sql: string): Promise<Array<{ value: string }>> => {
          if (sql.startsWith("SET LOCAL statement_timeout")) {
            return [];
          }

          const match: RegExpExecArray | null = SAMPLE_QUERY.exec(sql);

          if (!match) {
            throw new Error(`unexpected query: ${sql}`);
          }

          const key: string = `${match[2]}.${match[1]}`;
          database.sampleQueries.push(key);

          if (database.sampleFails?.includes(key)) {
            throw new Error(
              `canceling statement due to statement timeout near U2FsdGVkX1secret`,
            );
          }

          return (database.values[key] || [])
            .filter((value: string): boolean => {
              return value.startsWith("U2FsdGVkX1");
            })
            .slice(0, Number(match[3]))
            .map((value: string): { value: string } => {
              return { value };
            });
        },
      };
    },
  };

  jest
    .spyOn(PostgresAppInstance, "getDataSource")
    .mockReturnValue(dataSource as never);
}

function database(data: Partial<FakeDatabase> = {}): FakeDatabase {
  return {
    storedCheck: null,
    values: {},
    queries: [],
    sampleQueries: [],
    rollbacks: 0,
    releases: 0,
    ...data,
  };
}

function inserts(db: FakeDatabase): Array<RecordedQuery> {
  return db.queries.filter((query: RecordedQuery): boolean => {
    return query.sql.trim().startsWith("INSERT");
  });
}

type RecordedCalls = { mock: { calls: Array<Array<unknown>> } };

function loggedAt(level: "error" | "warn" | "info" | "debug"): Array<string> {
  return (logger[level] as unknown as RecordedCalls).mock.calls.map(
    (call: Array<unknown>): string => {
      return String(call[0]);
    },
  );
}

let service: Service;

beforeEach(() => {
  // A process of its own: nothing kept from another test's Health page.
  service = new Service();
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("a check is stored", () => {
  test("and the key reads it: one query and one decrypt, then the rotation's key check, none here, read - nothing written, nothing said", async () => {
    const db: FakeDatabase = database({
      storedCheck: await EncryptionKeyCheck.makeCheckValue(),
    });
    connect(db);
    const decrypts: RecordedCalls = jest.spyOn(
      SaltedAES,
      "decryptStrict",
    ) as unknown as RecordedCalls;

    expect(await service.checkAtBoot()).toEqual({
      verdict: EncryptionKeyCheckVerdict.Matches,
    });

    expect(db.queries).toEqual([
      {
        sql: `SELECT "keyCheck" FROM "InstanceEncryptionKeyCheck" WHERE "_id" = $1`,
        parameters: [INSTANCE_ENCRYPTION_KEY_CHECK_ROW_ID],
      },
      // RotationEnd, started without ENCRYPTION_SECRET_PREVIOUS (#13025).
      {
        sql: `SELECT "keyCheck", "rotationKeyCheck" FROM "InstanceEncryptionKeyCheck" WHERE "_id" = $1`,
        parameters: [INSTANCE_ENCRYPTION_KEY_CHECK_ROW_ID],
      },
    ]);
    expect(decrypts.mock.calls).toHaveLength(1);
    expect(db.sampleQueries).toEqual([]);
    expect(loggedAt("error")).toEqual([]);
    expect(loggedAt("warn")).toEqual([]);
  });

  test("and the key does not read it: the boot stops, after one line naming ENCRYPTION_SECRET", async () => {
    const db: FakeDatabase = database({
      storedCheck: encryptWith(ENCRYPTION_KEY_CHECK_TEXT, OTHER_KEY),
    });
    connect(db);

    await expect(
      service.checkAtBoot({ allowMismatch: false }),
    ).rejects.toBeInstanceOf(EncryptionSecretMismatchError);

    expect(loggedAt("error")).toHaveLength(1);
    expect(loggedAt("error")[0]).toMatch(
      /^ENCRYPTION_SECRET is not the key this database was encrypted with: .* OneUptime did not start, so nothing is written with the wrong key\. To start it with this key anyway, set ALLOW_ENCRYPTION_SECRET_MISMATCH to true\.$/,
    );
    expect(inserts(db)).toEqual([]);
  });

  test("the error the boot stops with is one line too", () => {
    const error: EncryptionSecretMismatchError =
      new EncryptionSecretMismatchError();

    expect(error.message).toMatch(
      /^ENCRYPTION_SECRET is not the key this database was encrypted with: .* OneUptime did not start\.$/,
    );
    expect(error.stack).not.toContain("\n");
  });

  test("and the key does not read it, with ALLOW_ENCRYPTION_SECRET_MISMATCH: the boot goes on, and says so", async () => {
    const db: FakeDatabase = database({
      storedCheck: encryptWith(ENCRYPTION_KEY_CHECK_TEXT, OTHER_KEY),
    });
    connect(db);

    expect(await service.checkAtBoot({ allowMismatch: true })).toEqual({
      verdict: EncryptionKeyCheckVerdict.DoesNotMatch,
    });
    expect(loggedAt("error")).toHaveLength(1);
    expect(loggedAt("error")[0]).toContain(
      "ALLOW_ENCRYPTION_SECRET_MISMATCH is true, so OneUptime starts anyway",
    );
    // The check stays the one the data was written with.
    expect(inserts(db)).toEqual([]);
  });
});

describe("no check is stored: an installation older than the check", () => {
  test("whose stored values all read: the check is written, with the key, on the one fixed row", async () => {
    const db: FakeDatabase = database({
      values: {
        "GlobalConfig.smtpPassword": [await Encryption.encrypt("smtp")],
        "MonitorSecret.secretValue": [
          await Encryption.encrypt("a monitor's secret"),
          "a value from before its column was encrypted",
        ],
      },
    });
    connect(db);

    expect(await service.checkAtBoot()).toEqual({
      verdict: EncryptionKeyCheckVerdict.Matches,
    });

    const [insert] = inserts(db);

    expect(insert?.sql).toContain('INSERT INTO "InstanceEncryptionKeyCheck"');
    expect(insert?.sql).toContain('ON CONFLICT ("_id") DO NOTHING');
    expect(insert?.parameters[0]).toBe(INSTANCE_ENCRYPTION_KEY_CHECK_ROW_ID);
    expect(Encryption.readsWith(insert?.parameters[1] as string)).toBe(
      ENCRYPTION_KEY_CHECK_TEXT,
    );
    expect(db.storedCheck).toBe(insert?.parameters[1]);
    expect(loggedAt("error")).toEqual([]);
    expect(loggedAt("info")[0]).toContain(
      "ENCRYPTION_SECRET reads the 2 stored values sampled",
    );
    // Each sample query ran in a transaction of its own, then let go.
    expect(db.rollbacks).toBe(0);
    expect(db.releases).toBe(1);
  });

  test("with nothing encrypted yet, a new installation: the check is written", async () => {
    const db: FakeDatabase = database();
    connect(db);

    expect((await service.checkAtBoot()).verdict).toBe(
      EncryptionKeyCheckVerdict.Matches,
    );
    expect(inserts(db)).toHaveLength(1);
  });

  test("whose sample does not read: it is said, the boot goes on, and no check is written", async () => {
    const db: FakeDatabase = database({
      values: {
        "GlobalConfig.smtpPassword": [encryptWith("smtp", OTHER_KEY)],
        "ProjectSMTPConfig.password": [await Encryption.encrypt("smtp")],
      },
    });
    connect(db);

    const result: EncryptionKeyCheckResult = await service.checkAtBoot();

    expect(result).toEqual({
      verdict: EncryptionKeyCheckVerdict.SampleDoesNotMatch,
      sample: { read: 1, unread: 1 },
    });
    expect(inserts(db)).toEqual([]);
    expect(loggedAt("error")).toHaveLength(1);
    expect(loggedAt("error")[0]).toContain(
      "(1 of 2 stored values sampled do not decrypt with it.)",
    );
  });

  test("reads the first tables first, a few values a column, and stops at the sample's size", async () => {
    const many: Array<string> = await Promise.all(
      Array.from({ length: 20 }, (_value: unknown, index: number) => {
        return Encryption.encrypt(`value ${index}`);
      }),
    );
    const db: FakeDatabase = database({
      values: {
        "GlobalConfig.smtpPassword": many,
        "GlobalConfig.twilioAuthToken": many,
        "GlobalConfig.metaWhatsAppAccessToken": many,
        "GlobalConfig.enterpriseLicenseKey": many,
        "GlobalConfig.telegramBotToken": many,
        "MonitorSecret.secretValue": many,
      },
    });
    connect(db);

    await service.checkAtBoot();

    expect(db.sampleQueries[0]?.startsWith("GlobalConfig.")).toBe(true);
    expect(db.sampleQueries).not.toContain("MonitorSecret.secretValue");
    expect(inserts(db)).toHaveLength(1);
  });

  test("a sample query that fails costs that column, never the boot, and never says a ciphertext", async () => {
    const db: FakeDatabase = database({
      values: {
        "ProjectSMTPConfig.password": [await Encryption.encrypt("smtp")],
      },
      sampleFails: ["GlobalConfig.smtpPassword"],
    });
    connect(db);

    expect((await service.checkAtBoot()).verdict).toBe(
      EncryptionKeyCheckVerdict.Matches,
    );
    expect(db.rollbacks).toBe(1);

    expect(loggedAt("debug").length).toBeGreaterThan(0);

    for (const line of loggedAt("debug")) {
      expect(line).not.toContain("U2FsdGVkX1");
    }
  });

  test("nothing read and a column not read: it cannot tell, and writes nothing", async () => {
    const db: FakeDatabase = database({
      sampleFails: ["GlobalConfig.smtpPassword"],
    });
    connect(db);

    expect(await service.checkAtBoot()).toEqual({
      verdict: EncryptionKeyCheckVerdict.Unknown,
      reason: "no stored value could be read to sample",
    });
    expect(inserts(db)).toEqual([]);
    expect(loggedAt("warn")[0]).toBe(
      "OneUptime could not check whether ENCRYPTION_SECRET is the key this database was encrypted with: no stored value could be read to sample.",
    );
  });

  test("another process, started with another key, wrote its check first: this one reads that check, and stops", async () => {
    const db: FakeDatabase = database({
      storedByAnotherProcess: encryptWith(ENCRYPTION_KEY_CHECK_TEXT, OTHER_KEY),
    });
    connect(db);

    await expect(
      service.checkAtBoot({ allowMismatch: false }),
    ).rejects.toBeInstanceOf(EncryptionSecretMismatchError);
    expect(db.storedCheck).toBe(db.storedByAnotherProcess);
  });

  test("the Health page writes nothing, and reads a sample at most once a minute", async () => {
    const db: FakeDatabase = database({
      values: {
        "GlobalConfig.smtpPassword": [encryptWith("smtp", OTHER_KEY)],
      },
    });
    connect(db);

    expect((await service.readForHealth()).verdict).toBe(
      EncryptionKeyCheckVerdict.SampleDoesNotMatch,
    );
    const sampled: number = db.sampleQueries.length;

    expect((await service.readForHealth()).verdict).toBe(
      EncryptionKeyCheckVerdict.SampleDoesNotMatch,
    );
    expect(db.sampleQueries).toHaveLength(sampled);
    expect(inserts(db)).toEqual([]);
  });
});

describe("what it cannot read, it says it cannot", () => {
  test("Postgres not connected", async () => {
    connect(database({ isConnected: false }));

    expect(await service.checkAtBoot()).toEqual({
      verdict: EncryptionKeyCheckVerdict.Unknown,
      reason: "PostgreSQL is not connected",
    });
    expect(await service.readForHealth()).toEqual({
      verdict: EncryptionKeyCheckVerdict.Unknown,
      reason: "PostgreSQL is not connected",
    });
  });

  test("the check's table cannot be read: never a match, never a refusal", async () => {
    connect(
      database({
        checkTableFails: new Error(
          'relation "InstanceEncryptionKeyCheck" does not exist',
        ),
      }),
    );

    const result: EncryptionKeyCheckResult = await service.checkAtBoot({
      allowMismatch: false,
    });

    expect(result.verdict).toBe(EncryptionKeyCheckVerdict.Unknown);
    expect(result.reason).toContain(
      'relation "InstanceEncryptionKeyCheck" does not exist',
    );
    expect(EncryptionKeyCheck.toHealthAnswer(result)).toBe("unknown");
  });

  test("the Health page reads a stored check live, every time", async () => {
    const db: FakeDatabase = database({
      storedCheck: await EncryptionKeyCheck.makeCheckValue(),
    });
    connect(db);

    expect((await service.readForHealth()).verdict).toBe(
      EncryptionKeyCheckVerdict.Matches,
    );

    // A database restored from another installation's backup.
    db.storedCheck = encryptWith(ENCRYPTION_KEY_CHECK_TEXT, OTHER_KEY);

    expect((await service.readForHealth()).verdict).toBe(
      EncryptionKeyCheckVerdict.DoesNotMatch,
    );
  });
});

describe("the columns a sample reads", () => {
  test("every encrypted text column, not JSON, the first tables first", () => {
    const columns: Array<KeyCheckSampleColumn> = Service.getSampleColumns({
      entityMetadatas: [
        Project,
        MonitorSecret,
        ProjectSmtpConfig,
        GlobalConfig,
      ].map(entityOf),
    } as never);

    const tables: Array<string> = columns.map(
      (column: KeyCheckSampleColumn): string => {
        return column.table;
      },
    );

    expect(tables[0]).toBe("GlobalConfig");
    expect(tables.indexOf("ProjectSMTPConfig")).toBeGreaterThan(
      tables.lastIndexOf("GlobalConfig"),
    );
    expect(tables.indexOf("MonitorSecret")).toBeGreaterThan(
      tables.lastIndexOf("ProjectSMTPConfig"),
    );

    for (const column of columns) {
      const model: BaseModel = new ([
        GlobalConfig,
        ProjectSmtpConfig,
        MonitorSecret,
        Project,
      ].find((candidate: { new (): BaseModel }): boolean => {
        return new candidate().tableName === column.table;
      }) as { new (): BaseModel })();

      expect(model.getTableColumnMetadata(column.column)?.type).not.toBe(
        TableColumnType.JSON,
      );
    }
  });

  test("each first table is a table with an encrypted column it reads", () => {
    for (const table of KEY_CHECK_SAMPLE_FIRST_TABLES) {
      const model: BaseModel | undefined = (
        Entities as Array<{ new (): BaseModel }>
      )
        .map((entity: { new (): BaseModel }): BaseModel => {
          return new entity();
        })
        .find((candidate: BaseModel): boolean => {
          return candidate.tableName === table;
        });

      expect({ table, isModel: Boolean(model) }).toEqual({
        table,
        isModel: true,
      });

      const readable: Array<string> = getTableColumnNames(
        model!,
      ).encrypted.filter((name: string): boolean => {
        return (
          model!.getTableColumnMetadata(name)?.type !== TableColumnType.JSON
        );
      });

      expect({ table, readable: readable.length > 0 }).toEqual({
        table,
        readable: true,
      });
    }
  });

  test("the sample is a dozen values at most", () => {
    expect(KEY_CHECK_SAMPLE_SIZE).toBe(12);
  });
});

/*
 * A rotation of ENCRYPTION_SECRET that has finished ends at a boot started
 * without ENCRYPTION_SECRET_PREVIOUS (#13025): RotationEnd, whose tests say
 * when the list is emptied. It is asked only once the key reads the check.
 */
describe("the boot ends a rotation of ENCRYPTION_SECRET that has finished", () => {
  function endsRotations(): RecordedCalls {
    return jest.spyOn(RotationEnd, "endIfOver").mockResolvedValue({
      outcome: RotationEndOutcome.NothingToEnd,
    }) as unknown as RecordedCalls;
  }

  test("once the key reads the check, on the check's row", async () => {
    connect(
      database({ storedCheck: await EncryptionKeyCheck.makeCheckValue() }),
    );
    const ends: RecordedCalls = endsRotations();

    await service.checkAtBoot();

    expect(ends.mock.calls).toEqual([
      [
        {
          dataSource: PostgresAppInstance.getDataSource(),
          keyCheckRowId: INSTANCE_ENCRYPTION_KEY_CHECK_ROW_ID,
        },
      ],
    ]);
  });

  test("never with a key the check or the sample does not read, nor when it cannot tell", async () => {
    const ends: RecordedCalls = endsRotations();

    connect(
      database({
        storedCheck: encryptWith(ENCRYPTION_KEY_CHECK_TEXT, OTHER_KEY),
      }),
    );
    expect((await service.checkAtBoot({ allowMismatch: true })).verdict).toBe(
      EncryptionKeyCheckVerdict.DoesNotMatch,
    );

    connect(
      database({
        values: {
          "GlobalConfig.smtpPassword": [encryptWith("smtp", OTHER_KEY)],
        },
      }),
    );
    expect((await service.checkAtBoot()).verdict).toBe(
      EncryptionKeyCheckVerdict.SampleDoesNotMatch,
    );

    connect(database({ isConnected: false }));
    expect((await service.checkAtBoot()).verdict).toBe(
      EncryptionKeyCheckVerdict.Unknown,
    );

    expect(ends.mock.calls).toEqual([]);
  });
});

/*
 * restore.sh asks Scripts/Install/EncryptionKeyCheck.js, with Node.js on the
 * host and none of this package, whether a backup's check reads with
 * config.env's ENCRYPTION_SECRET: it must read as the server does.
 */
describe("the restore script reads a backup as the server does", () => {
  const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");
  const SCRIPT_PATH: string = path.join(
    REPO_ROOT,
    "Scripts/Install/EncryptionKeyCheck.js",
  );
  const script: {
    ENCRYPTION_KEY_CHECK_TEXT: string;
    KEY_CHECK_TABLE: string;
    SAMPLE_TABLES: Array<string>;
    passphraseOf: (secret: string | undefined) => Buffer;
    decryptStrict: (ciphertext: string, passphrase: Buffer) => string | null;
    // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
  } = require(SCRIPT_PATH);

  test("the same known text, in the same table", () => {
    expect(script.ENCRYPTION_KEY_CHECK_TEXT).toBe(ENCRYPTION_KEY_CHECK_TEXT);
    expect(script.KEY_CHECK_TABLE).toBe(
      new InstanceEncryptionKeyCheck().tableName,
    );
    expect(Entities).toContain(InstanceEncryptionKeyCheck);
  });

  test("the same passphrase and the same strict reading", async () => {
    const checkValue: string = await EncryptionKeyCheck.makeCheckValue();
    const secret: string = String(process.env["ENCRYPTION_SECRET"] || "");

    expect(script.decryptStrict(checkValue, script.passphraseOf(secret))).toBe(
      ENCRYPTION_KEY_CHECK_TEXT,
    );
    expect(
      script.decryptStrict(checkValue, script.passphraseOf(OTHER_KEY)),
    ).toBeNull();
    expect(script.passphraseOf("some key")).toEqual(
      SaltedAES.passphraseOf("some key"),
    );
    // An empty ENCRYPTION_SECRET is "secret", as EnvironmentConfig reads it.
    expect(script.passphraseOf("")).toEqual(SaltedAES.passphraseOf("secret"));

    for (const text of ["x", "smtp-password", "ünïcodé 🚀", "a".repeat(999)]) {
      expect(
        script.decryptStrict(
          encryptWith(text, OTHER_KEY),
          script.passphraseOf(OTHER_KEY),
        ),
      ).toBe(text);
    }
  });

  test("the tables it reads of an older backup are tables the server samples first", () => {
    for (const table of script.SAMPLE_TABLES) {
      expect(KEY_CHECK_SAMPLE_FIRST_TABLES).toContain(table);
    }

    expect(fs.existsSync(SCRIPT_PATH)).toBe(true);
  });
});
