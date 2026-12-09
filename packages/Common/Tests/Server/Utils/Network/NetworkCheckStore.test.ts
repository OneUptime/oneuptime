import { describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  NetworkCheckCache,
  NetworkCheckStore,
} from "../../../../Server/Utils/Network/NetworkCheckStore";
import {
  NETWORK_CHECK_KEEP_FOR_MS,
  NetworkCheckOutcome,
  NetworkCheckResult,
  NetworkCheckService,
} from "../../../../Types/InstallationHealth/NetworkCheck";

/*
 * WHAT THE LAST NETWORK CHECK FOUND, KEPT FOR A DAY (#12778).
 *
 * A check runs when an admin asks; what it found is kept in Valkey for a
 * day, for every App server, and in the process too, for when Valkey
 * cannot be reached. Reading never runs a check, and two requests for one
 * at once share the one run.
 */

const CHECKED_AT: number = Date.parse("2026-12-04T10:00:00.000Z");

const RESULT: NetworkCheckResult = {
  checkedAt: new Date(CHECKED_AT).toISOString(),
  resolvers: ["127.0.0.11"],
  hosts: [
    {
      service: NetworkCheckService.SmsAndCalls,
      host: "api.twilio.com",
      port: 443,
      isTls: true,
      usesProxy: true,
      outcome: NetworkCheckOutcome.Refused,
      via: null,
      latencyMs: null,
      addresses: ["203.0.113.7"],
      issuer: null,
      error: "ECONNREFUSED",
    },
  ],
};

class FakeCache implements NetworkCheckCache {
  public value: string | null = null;
  public expiresInSeconds: number | null = null;
  public isBroken: boolean = false;

  public async get(): Promise<string | null> {
    if (this.isBroken) {
      throw new Error("Valkey is gone");
    }

    return this.value;
  }

  public async set(value: string, expiresInSeconds: number): Promise<void> {
    if (this.isBroken) {
      throw new Error("Valkey is gone");
    }

    this.value = value;
    this.expiresInSeconds = expiresInSeconds;
  }
}

describe("what is kept", () => {
  test("goes to Valkey for a day, and reads back", async () => {
    const cache: FakeCache = new FakeCache();
    const store: NetworkCheckStore = new NetworkCheckStore(
      (): FakeCache => {
        return cache;
      },
      (): number => {
        return CHECKED_AT + 1000;
      },
    );

    await store.save(RESULT);

    expect(cache.expiresInSeconds).toBe(24 * 60 * 60);
    expect(JSON.parse(cache.value || "null")).toEqual(RESULT);

    // Another App server's store reads the same answer.
    const other: NetworkCheckStore = new NetworkCheckStore(
      (): FakeCache => {
        return cache;
      },
      (): number => {
        return CHECKED_AT + 1000;
      },
    );

    expect(await other.read()).toEqual(RESULT);
  });

  test("is not shown once a day has passed", async () => {
    const cache: FakeCache = new FakeCache();
    let now: number = CHECKED_AT;
    const store: NetworkCheckStore = new NetworkCheckStore(
      (): FakeCache => {
        return cache;
      },
      (): number => {
        return now;
      },
    );

    await store.save(RESULT);
    now = CHECKED_AT + NETWORK_CHECK_KEEP_FOR_MS;

    expect(await store.read()).toBeNull();
  });

  test("with Valkey down, this process's own is read", async () => {
    const cache: FakeCache = new FakeCache();
    cache.isBroken = true;
    const store: NetworkCheckStore = new NetworkCheckStore(
      (): FakeCache => {
        return cache;
      },
      (): number => {
        return CHECKED_AT;
      },
    );

    await store.save(RESULT);

    expect(await store.read()).toEqual(RESULT);
  });

  test("with no Valkey at all, this process's own is read", async () => {
    const store: NetworkCheckStore = new NetworkCheckStore(
      (): null => {
        return null;
      },
      (): number => {
        return CHECKED_AT;
      },
    );

    expect(await store.read()).toBeNull();

    await store.save(RESULT);

    expect(await store.read()).toEqual(RESULT);
  });

  test("a kept value that is not a result is none", async () => {
    const cache: FakeCache = new FakeCache();
    cache.value = "{not json";
    const store: NetworkCheckStore = new NetworkCheckStore(
      (): FakeCache => {
        return cache;
      },
      (): number => {
        return CHECKED_AT;
      },
    );

    expect(await store.read()).toBeNull();
  });
});

describe("a check", () => {
  test("is kept once it is done", async () => {
    const cache: FakeCache = new FakeCache();
    const store: NetworkCheckStore = new NetworkCheckStore(
      (): FakeCache => {
        return cache;
      },
      (): number => {
        return CHECKED_AT;
      },
    );

    expect(
      await store.run(async (): Promise<NetworkCheckResult> => {
        return RESULT;
      }),
    ).toEqual(RESULT);
    expect(await store.read()).toEqual(RESULT);
  });

  test("asked for twice at once runs once", async () => {
    const store: NetworkCheckStore = new NetworkCheckStore(
      (): null => {
        return null;
      },
      (): number => {
        return CHECKED_AT;
      },
    );
    let finish: (result: NetworkCheckResult) => void = (): void => {};
    const check: Mock<() => Promise<NetworkCheckResult>> = jest.fn(
      (): Promise<NetworkCheckResult> => {
        return new Promise<NetworkCheckResult>(
          (resolve: (result: NetworkCheckResult) => void) => {
            finish = resolve;
          },
        );
      },
    );

    const first: Promise<NetworkCheckResult> = store.run(check);
    const second: Promise<NetworkCheckResult> = store.run(check);

    finish(RESULT);

    expect(await first).toEqual(RESULT);
    expect(await second).toEqual(RESULT);
    expect(check).toHaveBeenCalledTimes(1);

    // Once it is done, the next one runs again.
    const third: Promise<NetworkCheckResult> = store.run(check);
    finish(RESULT);
    await third;

    expect(check).toHaveBeenCalledTimes(2);
  });

  test("that fails keeps nothing, says so, and lets the next one run", async () => {
    const store: NetworkCheckStore = new NetworkCheckStore(
      (): null => {
        return null;
      },
      (): number => {
        return CHECKED_AT;
      },
    );

    await expect(
      store.run(async (): Promise<NetworkCheckResult> => {
        throw new Error("Global Config not found");
      }),
    ).rejects.toThrow("Global Config not found");
    expect(await store.read()).toBeNull();
    expect(
      await store.run(async (): Promise<NetworkCheckResult> => {
        return RESULT;
      }),
    ).toEqual(RESULT);
  });
});
