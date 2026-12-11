import GlobalCache, {
  CacheSetOptions,
  CacheStringEntry,
} from "../../../../Server/Infrastructure/GlobalCache";
import IncomingRequestKnownKeyStore from "../../../../Server/Utils/Monitor/IncomingRequestKnownKeyStore";
import OneUptimeDate from "../../../../Types/Date";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * Known Incoming Request monitor URL keys, kept in Redis as hashed presence
 * markers (IncomingRequestKnownKeyStore) so the ingest edge can place real
 * monitors on their very first request (and after MonitorSecretKeyCache's
 * 60-second TTL expires) without ever querying Postgres for made-up keys or
 * writing fake arrival timestamps into IncomingRequestReceivedAtStore.
 *
 * Redis is a map; it can be made to fail.
 */

jest.mock("../../../../Server/Utils/Logger");

let redis: Map<string, string>;
let redisFails: boolean;
let expiries: Array<number | undefined>;
let setStringsCalls: Array<{
  namespace: string;
  entries: Array<CacheStringEntry>;
  options: CacheSetOptions;
}>;

const SECRET_KEY: string = ObjectID.generate().toString();
const OTHER_SECRET_KEY: string = ObjectID.generate().toString();

beforeEach(() => {
  redis = new Map<string, string>();
  redisFails = false;
  expiries = [];
  setStringsCalls = [];

  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(async (namespace: string, key: string) => {
      if (redisFails) {
        throw new Error("Redis is down");
      }

      return redis.get(`${namespace}-${key}`) ?? null;
    });

  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (
        namespace: string,
        key: string,
        value: string,
        options?: { expiresInSeconds?: number | undefined },
      ) => {
        if (redisFails) {
          throw new Error("Redis is down");
        }

        expiries.push(options?.expiresInSeconds);
        redis.set(`${namespace}-${key}`, value);
      },
    );

  jest
    .spyOn(GlobalCache, "setStrings")
    .mockImplementation(
      async (
        namespace: string,
        entries: Array<CacheStringEntry>,
        options: CacheSetOptions,
      ) => {
        if (redisFails) {
          throw new Error("Redis is down");
        }

        setStringsCalls.push({ namespace, entries, options });
        expiries.push(options.expiresInSeconds);

        for (const entry of entries) {
          redis.set(`${namespace}-${entry.key}`, entry.value);
        }
      },
    );

  jest
    .spyOn(GlobalCache, "deleteKey")
    .mockImplementation(async (namespace: string, key: string) => {
      if (redisFails) {
        throw new Error("Redis is down");
      }

      redis.delete(`${namespace}-${key}`);
    });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("IncomingRequestKnownKeyStore", () => {
  test("an unregistered key is not known", async () => {
    expect(await IncomingRequestKnownKeyStore.isKnown(SECRET_KEY)).toBe(false);
  });

  test("a remembered key is known, and another key is not", async () => {
    await IncomingRequestKnownKeyStore.remember(SECRET_KEY);

    expect(await IncomingRequestKnownKeyStore.isKnown(SECRET_KEY)).toBe(true);
    expect(await IncomingRequestKnownKeyStore.isKnown(OTHER_SECRET_KEY)).toBe(
      false,
    );
  });

  test("case, surrounding spaces and ObjectID wrappers all resolve to the same key", async () => {
    await IncomingRequestKnownKeyStore.remember(
      `  ${SECRET_KEY.toUpperCase()}  `,
    );

    expect(
      await IncomingRequestKnownKeyStore.isKnown(new ObjectID(SECRET_KEY)),
    ).toBe(true);
    expect(
      await IncomingRequestKnownKeyStore.isKnown(SECRET_KEY.toLowerCase()),
    ).toBe(true);
  });

  test("the secret key never appears in Redis, in a key name or a value", async () => {
    await IncomingRequestKnownKeyStore.remember(SECRET_KEY);

    expect(redis.size).toBe(1);

    for (const [name, value] of Array.from(redis.entries())) {
      expect(name.toLowerCase()).not.toContain(SECRET_KEY.toLowerCase());
      expect(value.toLowerCase()).not.toContain(SECRET_KEY.toLowerCase());
    }
  });

  test("an entry is kept for one day", async () => {
    await IncomingRequestKnownKeyStore.remember(SECRET_KEY);

    const oneDay: number = OneUptimeDate.getSecondsInDays(1);
    expect(IncomingRequestKnownKeyStore.EXPIRES_IN_SECONDS).toBe(oneDay);
    expect(expiries).toEqual([oneDay]);
  });

  test("rememberBatch writes unique valid keys in one pipelined batch and skips empty input", async () => {
    await IncomingRequestKnownKeyStore.rememberBatch([null, undefined, "   "]);
    expect(setStringsCalls).toHaveLength(0);
    expect(redis.size).toBe(0);

    await IncomingRequestKnownKeyStore.rememberBatch([
      SECRET_KEY,
      new ObjectID(SECRET_KEY),
      ` ${SECRET_KEY.toUpperCase()} `,
      OTHER_SECRET_KEY,
      null,
      undefined,
      "",
    ]);

    expect(setStringsCalls).toHaveLength(1);
    expect(setStringsCalls[0]!.namespace).toBe(
      IncomingRequestKnownKeyStore.NAMESPACE,
    );
    expect(setStringsCalls[0]!.entries).toHaveLength(2);
    expect(setStringsCalls[0]!.options.expiresInSeconds).toBe(
      IncomingRequestKnownKeyStore.EXPIRES_IN_SECONDS,
    );
    expect(await IncomingRequestKnownKeyStore.isKnown(SECRET_KEY)).toBe(true);
    expect(await IncomingRequestKnownKeyStore.isKnown(OTHER_SECRET_KEY)).toBe(
      true,
    );
  });

  test("a forgotten key is no longer known", async () => {
    await IncomingRequestKnownKeyStore.remember(SECRET_KEY);
    await IncomingRequestKnownKeyStore.forget(SECRET_KEY);

    expect(await IncomingRequestKnownKeyStore.isKnown(SECRET_KEY)).toBe(false);
  });

  test("empty, null or undefined keys never touch Redis", async () => {
    for (const empty of [null, undefined, "", "   "]) {
      await IncomingRequestKnownKeyStore.remember(empty);
      await IncomingRequestKnownKeyStore.forget(empty);
      expect(await IncomingRequestKnownKeyStore.isKnown(empty)).toBe(false);
      expect(IncomingRequestKnownKeyStore.getKey(empty)).toBeNull();
    }

    expect(redis.size).toBe(0);
  });

  test("a Redis failure never throws and degrades to unknown", async () => {
    await IncomingRequestKnownKeyStore.remember(SECRET_KEY);

    redisFails = true;

    await expect(
      IncomingRequestKnownKeyStore.isKnown(SECRET_KEY),
    ).resolves.toBe(false);
    await expect(
      IncomingRequestKnownKeyStore.remember(OTHER_SECRET_KEY),
    ).resolves.toBeUndefined();
    await expect(
      IncomingRequestKnownKeyStore.rememberBatch([OTHER_SECRET_KEY]),
    ).resolves.toBeUndefined();
    await expect(
      IncomingRequestKnownKeyStore.forget(SECRET_KEY),
    ).resolves.toBeUndefined();
  });
});
