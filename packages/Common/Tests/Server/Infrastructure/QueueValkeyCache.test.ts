import GlobalCache, {
  DELETE_KEY_IF_VALUE_SCRIPT,
} from "../../../Server/Infrastructure/GlobalCache";
import JobDataRedis from "../../../Server/Infrastructure/JobDataRedis";
import QueueValkeyCache, {
  ValkeyStringStore,
} from "../../../Server/Infrastructure/QueueValkeyCache";
import { ClientType } from "../../../Server/Infrastructure/Redis";
import DatabaseNotConnectedException from "../../../Types/Exception/DatabaseNotConnectedException";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";

/*
 * #13051. What the runs of OneUptime's own health jobs share - their lease
 * and the time they last ran - is kept in the Valkey the queues use first,
 * so a cache Valkey that is down does not stop jobs the queue Valkey still
 * runs; and in the cache Valkey after it, for the standby timer that runs
 * while the queue Valkey is down.
 */

type FakeClient = {
  get: Mock<(key: string) => Promise<string | null>>;
  set: Mock<(...args: Array<unknown>) => Promise<string | null>>;
  eval: Mock<(...args: Array<unknown>) => Promise<unknown>>;
};

const makeClient: () => FakeClient = (): FakeClient => {
  return {
    get: jest.fn<(key: string) => Promise<string | null>>(),
    set: jest.fn<(...args: Array<unknown>) => Promise<string | null>>(),
    eval: jest.fn<(...args: Array<unknown>) => Promise<unknown>>(),
  };
};

const useQueueClient: (client: FakeClient | null) => void = (
  client: FakeClient | null,
): void => {
  jest
    .spyOn(JobDataRedis, "getConnectedClient")
    .mockReturnValue(client as unknown as ClientType | null);
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("where a job keeps what its runs share", () => {
  test("with the queues on the cache Valkey: that one Valkey, through GlobalCache as before", async () => {
    jest.spyOn(JobDataRedis, "isQueueValkeySeparate").mockReturnValue(false);
    const cacheTake: SpyInstance<typeof GlobalCache.setStringIfNotExists> = jest
      .spyOn(GlobalCache, "setStringIfNotExists")
      .mockResolvedValue(true);

    const stores: Array<ValkeyStringStore> =
      QueueValkeyCache.getStoresQueueFirst();

    expect(
      stores.map((store: ValkeyStringStore): string => {
        return store.name;
      }),
    ).toEqual(["Valkey"]);

    await expect(
      stores[0]!.setStringIfNotExists("lease", "label", "token", {
        expiresInSeconds: 60,
      }),
    ).resolves.toBe(true);
    expect(cacheTake).toHaveBeenCalledWith("lease", "label", "token", {
      expiresInSeconds: 60,
    });
  });

  test("with the queues on a Valkey of their own: that one first, then the cache Valkey", async () => {
    jest.spyOn(JobDataRedis, "isQueueValkeySeparate").mockReturnValue(true);
    const queueClient: FakeClient = makeClient();
    queueClient.get.mockResolvedValue("from the queue Valkey");
    useQueueClient(queueClient);
    jest
      .spyOn(GlobalCache, "getString")
      .mockResolvedValue("from the cache Valkey");

    const stores: Array<ValkeyStringStore> =
      QueueValkeyCache.getStoresQueueFirst();

    expect(
      stores.map((store: ValkeyStringStore): string => {
        return store.name;
      }),
    ).toEqual(["the queue Valkey", "the cache Valkey"]);

    await expect(stores[0]!.getString("ns", "key")).resolves.toBe(
      "from the queue Valkey",
    );
    await expect(stores[1]!.getString("ns", "key")).resolves.toBe(
      "from the cache Valkey",
    );
  });
});

describe("the queue Valkey's strings", () => {
  test("a lease is created only where none is: SET NX, with its expiry", async () => {
    const client: FakeClient = makeClient();
    useQueueClient(client);

    client.set.mockResolvedValueOnce("OK").mockResolvedValueOnce(null);

    await expect(
      QueueValkeyCache.setStringIfNotExists("lease", "label", "token", {
        expiresInSeconds: 1200,
      }),
    ).resolves.toBe(true);
    await expect(
      QueueValkeyCache.setStringIfNotExists("lease", "label", "token", {
        expiresInSeconds: 1200,
      }),
    ).resolves.toBe(false);

    expect(client.set).toHaveBeenCalledWith(
      "lease-label",
      "token",
      "EX",
      1200,
      "NX",
    );
  });

  test("a lease is given back only by its holder: compare-and-delete, as GlobalCache's", async () => {
    const client: FakeClient = makeClient();
    useQueueClient(client);

    client.eval.mockResolvedValueOnce(1).mockResolvedValueOnce(0);

    await expect(
      QueueValkeyCache.deleteKeyIfValue("lease", "label", "token"),
    ).resolves.toBe(true);
    await expect(
      QueueValkeyCache.deleteKeyIfValue("lease", "label", "token"),
    ).resolves.toBe(false);

    expect(client.eval).toHaveBeenCalledWith(
      DELETE_KEY_IF_VALUE_SCRIPT,
      1,
      "lease-label",
      "token",
    );
  });

  test("a string is written with its expiry, and read back; an empty one reads as none", async () => {
    const client: FakeClient = makeClient();
    useQueueClient(client);

    client.set.mockResolvedValue("OK");
    client.get.mockResolvedValueOnce("value").mockResolvedValueOnce("");

    await QueueValkeyCache.setString("ns", "key", "value", {
      expiresInSeconds: 60,
    });

    expect(client.set).toHaveBeenCalledWith("ns-key", "value", "EX", 60);
    await expect(QueueValkeyCache.getString("ns", "key")).resolves.toBe(
      "value",
    );
    await expect(QueueValkeyCache.getString("ns", "key")).resolves.toBeNull();
    expect(client.get).toHaveBeenCalledWith("ns-key");
  });

  test("while the queue Valkey is not connected, each says so, and the cache Valkey is not used in its place", async () => {
    useQueueClient(null);
    const cacheTake: SpyInstance<typeof GlobalCache.setStringIfNotExists> =
      jest.spyOn(GlobalCache, "setStringIfNotExists");

    const calls: Array<() => Promise<unknown>> = [
      (): Promise<unknown> => {
        return QueueValkeyCache.getString("ns", "key");
      },
      (): Promise<unknown> => {
        return QueueValkeyCache.setString("ns", "key", "value", {
          expiresInSeconds: 60,
        });
      },
      (): Promise<unknown> => {
        return QueueValkeyCache.setStringIfNotExists("ns", "key", "value", {
          expiresInSeconds: 60,
        });
      },
      (): Promise<unknown> => {
        return QueueValkeyCache.deleteKeyIfValue("ns", "key", "value");
      },
    ];

    for (const call of calls) {
      const attempt: Promise<unknown> = call();
      await expect(attempt).rejects.toThrow(DatabaseNotConnectedException);
      await expect(attempt).rejects.toThrow(
        "OneUptime is not connected to the Valkey that holds its queues. It connects again by itself once that Valkey answers.",
      );
    }

    expect(cacheTake).not.toHaveBeenCalled();
  });
});
