import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ---------------------------------------------------------------------------
 * ONE BROWSER PUSH KEY PAIR PER INSTALLATION, MADE BY WHICHEVER PROCESS
 * STARTS FIRST (#12843).
 *
 * A browser subscribed with one pair gets nothing signed with another, so
 * every OneUptime process, and every restart, must push with the same pair:
 * InstanceVapidKeyService reads the one row, and makes it - with an INSERT
 * that does nothing when another process stored one first - only when there
 * is none, then reads what was stored. The private key is stored encrypted.
 * A row that holds no usable pair is refused, never pushed with. It does
 * all that only while the environment sets neither VAPID key; with both set
 * it reads and writes nothing, and with one set it says which is missing.
 * It never stops the boot. Postgres is a stand-in here that keeps one row
 * and settles the insert as ON CONFLICT DO NOTHING does.
 * ---------------------------------------------------------------------------
 */

const mockEnv: {
  publicKey: string | undefined;
  privateKey: string | undefined;
} = { publicKey: undefined, privateKey: undefined };

jest.mock("../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };

  Object.defineProperty(mocked, "VapidPublicKey", {
    get: (): string | undefined => {
      return mockEnv.publicKey;
    },
  });
  Object.defineProperty(mocked, "VapidPrivateKey", {
    get: (): string | undefined => {
      return mockEnv.privateKey;
    },
  });

  return mocked;
});

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import InstanceVapidKeyService, {
  describeOneVapidKeySet,
  INSTALLATION_VAPID_KEYS_LOADED_MESSAGE,
  INSTANCE_VAPID_KEY_ROW_ID,
  UNUSABLE_VAPID_KEY_MESSAGE,
} from "../../../Server/Services/InstanceVapidKeyService";
import Encryption from "../../../Server/Utils/Encryption";
import logger from "../../../Server/Utils/Logger";
import VapidKeys, { VapidKeyPair } from "../../../Server/Utils/VapidKeys";
import ObjectID from "../../../Types/ObjectID";

interface StoredRow {
  publicKey: unknown;
  privateKey: unknown;
}

const database: {
  row: StoredRow | null;
  statements: Array<{ sql: string; parameters: Array<unknown> }>;
  // A row another process stores while this one makes its pair.
  storedMeanwhile: StoredRow | null;
  // Every statement fails, as when Postgres is not there.
  fails: boolean;
} = { row: null, statements: [], storedMeanwhile: null, fails: false };

const stored: VapidKeyPair = VapidKeys.generateKeyPair();

function inserts(): Array<{ sql: string; parameters: Array<unknown> }> {
  return database.statements.filter((statement: { sql: string }): boolean => {
    return statement.sql.includes("INSERT");
  });
}

async function storeEncrypted(keyPair: VapidKeyPair): Promise<void> {
  database.row = {
    publicKey: keyPair.publicKey,
    privateKey: await Encryption.encrypt(keyPair.privateKey),
  };
}

beforeEach(() => {
  mockEnv.publicKey = undefined;
  mockEnv.privateKey = undefined;
  database.row = null;
  database.statements = [];
  database.storedMeanwhile = null;
  database.fails = false;
  VapidKeys.forgetInstallationKeysForTests();
  jest.mocked(logger.warn).mockClear();
  jest.mocked(logger.info).mockClear();

  jest.spyOn(InstanceVapidKeyService, "getRepository").mockReturnValue({
    manager: {
      query: async (
        sql: string,
        parameters: Array<unknown>,
      ): Promise<unknown> => {
        database.statements.push({ sql, parameters });

        if (database.fails) {
          throw new Error('relation "InstanceVapidKey" does not exist');
        }

        if (sql.trim().startsWith("SELECT")) {
          expect(parameters).toEqual([INSTANCE_VAPID_KEY_ROW_ID]);
          return database.row ? [database.row] : [];
        }

        if (sql.trim().startsWith("INSERT")) {
          if (database.storedMeanwhile) {
            database.row = database.storedMeanwhile;
          }

          if (!database.row) {
            database.row = {
              publicKey: parameters[1],
              privateKey: parameters[2],
            };
          }

          return [];
        }

        throw new Error(`Unexpected statement: ${sql}`);
      },
    },
  } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  VapidKeys.forgetInstallationKeysForTests();
});

describe("InstanceVapidKeyService.getOrCreateKeyPair", () => {
  test("reads the stored pair, decrypting its private key, and makes none", async () => {
    await storeEncrypted(stored);

    await expect(InstanceVapidKeyService.getOrCreateKeyPair()).resolves.toEqual(
      stored,
    );
    expect(inserts()).toHaveLength(0);
  });

  test("with none stored, makes one, stores it with its private key encrypted, and reads back what was stored", async () => {
    const keyPair: VapidKeyPair =
      await InstanceVapidKeyService.getOrCreateKeyPair();
    const insert: { sql: string; parameters: Array<unknown> } = inserts()[0]!;

    expect(VapidKeys.isKeyPair(keyPair)).toBe(true);
    expect(insert.sql).toContain('INSERT INTO "InstanceVapidKey"');
    expect(insert.sql).toContain('ON CONFLICT ("_id") DO NOTHING');
    expect(insert.parameters[0]).toBe(INSTANCE_VAPID_KEY_ROW_ID);
    expect(INSTANCE_VAPID_KEY_ROW_ID).toBe(
      ObjectID.getZeroObjectID().toString(),
    );

    // The public key as it is; the private key kept encrypted.
    expect(insert.parameters[1]).toBe(keyPair.publicKey);
    expect(Encryption.looksEncrypted(insert.parameters[2] as string)).toBe(
      true,
    );
    expect(insert.parameters[2]).not.toContain(keyPair.privateKey);
    expect(await Encryption.decrypt(insert.parameters[2] as string)).toBe(
      keyPair.privateKey,
    );

    // A restart reads the pair it made.
    database.statements = [];

    await expect(InstanceVapidKeyService.getOrCreateKeyPair()).resolves.toEqual(
      keyPair,
    );
    expect(inserts()).toHaveLength(0);
  });

  test("a pair another process stored first is the one every process pushes with", async () => {
    database.storedMeanwhile = {
      publicKey: stored.publicKey,
      privateKey: await Encryption.encrypt(stored.privateKey),
    };

    await expect(InstanceVapidKeyService.getOrCreateKeyPair()).resolves.toEqual(
      stored,
    );
  });

  test("a private key stored before it was encrypted still reads", async () => {
    database.row = {
      publicKey: stored.publicKey,
      privateKey: stored.privateKey,
    };

    await expect(InstanceVapidKeyService.getOrCreateKeyPair()).resolves.toEqual(
      stored,
    );
  });

  test.each([
    [
      "the public key of another pair",
      async (): Promise<StoredRow> => {
        return {
          publicKey: VapidKeys.generateKeyPair().publicKey,
          privateKey: await Encryption.encrypt(stored.privateKey),
        };
      },
    ],
    [
      "a private key that is not one",
      async (): Promise<StoredRow> => {
        return {
          publicKey: stored.publicKey,
          privateKey: await Encryption.encrypt("not a key"),
        };
      },
    ],
    [
      "a private key encrypted with another ENCRYPTION_SECRET",
      async (): Promise<StoredRow> => {
        const encrypted: string = await Encryption.encrypt(stored.privateKey);

        // The same shape, with a cipher text that does not decrypt.
        return {
          publicKey: stored.publicKey,
          privateKey: `${encrypted.slice(0, -4)}AAAA`,
        };
      },
    ],
    [
      "no text at all",
      async (): Promise<StoredRow> => {
        return { publicKey: null, privateKey: null };
      },
    ],
  ])(
    "a row that holds %s is refused, never pushed with",
    async (_: string, row: () => Promise<StoredRow>) => {
      database.row = await row();

      await expect(
        InstanceVapidKeyService.getOrCreateKeyPair(),
      ).rejects.toThrow(UNUSABLE_VAPID_KEY_MESSAGE);
      expect(inserts()).toHaveLength(0);
    },
  );
});

describe("InstanceVapidKeyService.loadVapidKeys, at every process's boot", () => {
  test("with neither key set, pushes with the installation's own pair from then on, and says so", async () => {
    await storeEncrypted(stored);

    await InstanceVapidKeyService.loadVapidKeys();

    expect(VapidKeys.get()).toEqual(stored);
    expect(VapidKeys.isSetUp()).toBe(true);
    expect(logger.info).toHaveBeenCalledWith(
      INSTALLATION_VAPID_KEYS_LOADED_MESSAGE,
    );
    expect(logger.warn).not.toHaveBeenCalled();
  });

  test("on a new installation, makes the pair, and every process after it loads that one", async () => {
    await InstanceVapidKeyService.loadVapidKeys();

    const made: VapidKeyPair | null = VapidKeys.get();

    expect(made).not.toBeNull();
    expect(VapidKeys.isKeyPair(made)).toBe(true);
    expect(inserts()).toHaveLength(1);

    // Another process, or a restart.
    VapidKeys.forgetInstallationKeysForTests();
    database.statements = [];

    await InstanceVapidKeyService.loadVapidKeys();

    expect(VapidKeys.get()).toEqual(made);
    expect(inserts()).toHaveLength(0);
  });

  test("with both keys set, pushes with them, and reads and writes nothing", async () => {
    const own: VapidKeyPair = VapidKeys.generateKeyPair();

    mockEnv.publicKey = own.publicKey;
    mockEnv.privateKey = own.privateKey;
    await storeEncrypted(stored);

    await InstanceVapidKeyService.loadVapidKeys();

    expect(database.statements).toEqual([]);
    expect(VapidKeys.get()).toEqual(own);
    expect(logger.warn).not.toHaveBeenCalled();
  });

  test.each([
    [
      "the public key",
      { publicKey: stored.publicKey, privateKey: undefined },
      "VAPID_PUBLIC_KEY is set but VAPID_PRIVATE_KEY is not",
    ],
    [
      "the private key",
      { publicKey: undefined, privateKey: stored.privateKey },
      "VAPID_PRIVATE_KEY is set but VAPID_PUBLIC_KEY is not",
    ],
  ])(
    "with only %s set, makes no pair, pushes with none, and says which key is missing",
    async (
      _: string,
      environment: {
        publicKey: string | undefined;
        privateKey: string | undefined;
      },
      said: string,
    ) => {
      mockEnv.publicKey = environment.publicKey;
      mockEnv.privateKey = environment.privateKey;

      await InstanceVapidKeyService.loadVapidKeys();

      expect(database.statements).toEqual([]);
      expect(VapidKeys.get()).toBeNull();
      expect(jest.mocked(logger.warn).mock.calls).toEqual([
        [
          describeOneVapidKeySet(
            environment.publicKey
              ? { set: "VAPID_PUBLIC_KEY", missing: "VAPID_PRIVATE_KEY" }
              : { set: "VAPID_PRIVATE_KEY", missing: "VAPID_PUBLIC_KEY" },
          ),
        ],
      ]);
      expect(jest.mocked(logger.warn).mock.calls[0]![0]).toContain(said);
    },
  );

  test("never stops the boot: without a pair it can read or make, browser push is off and it says why", async () => {
    database.fails = true;

    await expect(InstanceVapidKeyService.loadVapidKeys()).resolves.toBe(
      undefined,
    );
    expect(VapidKeys.get()).toBeNull();
    expect(jest.mocked(logger.warn).mock.calls[0]![0]).toContain(
      'OneUptime could not load or make its browser push key pair, so it pushes nothing to browsers until it restarts: relation "InstanceVapidKey" does not exist',
    );

    database.fails = false;
    database.row = { publicKey: null, privateKey: null };
    jest.mocked(logger.warn).mockClear();

    await InstanceVapidKeyService.loadVapidKeys();

    expect(VapidKeys.get()).toBeNull();
    expect(jest.mocked(logger.warn).mock.calls[0]![0]).toContain(
      UNUSABLE_VAPID_KEY_MESSAGE,
    );
  });
});
