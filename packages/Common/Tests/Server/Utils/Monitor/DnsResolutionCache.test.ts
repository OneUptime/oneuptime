import { afterEach, describe, expect, jest, test } from "@jest/globals";
import DnsResolutionCache, {
  DEFAULT_DNS_LOOKUP_TIMEOUT_MS,
  DnsLookupTurns,
  DnsResolution,
  MAX_DNS_LOOKUP_HOLD_MS,
  MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE,
  ResolveHostnameFunction,
  getThreadpoolSize,
} from "../../../../Server/Utils/Monitor/DnsResolutionCache";

/*
 * DnsResolutionCache correlates datagram source IPs (SNMP traps, syslog) to
 * NetworkDevices registered by DNS name. It must not hammer the resolver on
 * every datagram, so these tests pin the caching contract: positive results
 * are cached for the TTL, failures are negative-cached as an empty list,
 * the oldest entry is evicted at maxEntries, and hostnames are keyed
 * case-insensitively. The resolver and clock are injected so no real DNS
 * lookup or wall-clock wait is involved.
 */

const TTL_IN_MS: number = 1000;

interface TestHarness {
  cache: DnsResolutionCache;
  callCount: () => number;
  calledWith: () => Array<string>;
  advanceClock: (byMs: number) => void;
}

function makeHarness(options: {
  addressesByHostname?: Record<string, Array<string>>;
  rejectAll?: boolean;
  maxEntries?: number;
}): TestHarness {
  let nowInMs: number = 0;
  const calls: Array<string> = [];

  const resolver: ResolveHostnameFunction = (
    hostname: string,
  ): Promise<Array<string>> => {
    calls.push(hostname);

    if (options.rejectAll) {
      return Promise.reject(new Error(`ENOTFOUND ${hostname}`));
    }

    return Promise.resolve(
      options.addressesByHostname?.[hostname.toLowerCase()] || [],
    );
  };

  const cache: DnsResolutionCache = new DnsResolutionCache({
    ttlInMs: TTL_IN_MS,
    resolver: resolver,
    now: () => {
      return nowInMs;
    },
    ...(options.maxEntries !== undefined
      ? { maxEntries: options.maxEntries }
      : {}),
  });

  return {
    cache: cache,
    callCount: () => {
      return calls.length;
    },
    calledWith: () => {
      return calls;
    },
    advanceClock: (byMs: number) => {
      nowInMs += byMs;
    },
  };
}

describe("DnsResolutionCache", () => {
  test("caches a positive result within the TTL — resolver called once", async () => {
    const harness: TestHarness = makeHarness({
      addressesByHostname: { "router.example.com": ["10.0.0.1", "10.0.0.2"] },
    });

    const first: Array<string> =
      await harness.cache.resolve("router.example.com");
    expect(first).toEqual(["10.0.0.1", "10.0.0.2"]);
    expect(harness.callCount()).toBe(1);

    // Just inside the TTL — the cached addresses come back, no new lookup.
    harness.advanceClock(TTL_IN_MS - 1);

    const second: Array<string> =
      await harness.cache.resolve("router.example.com");
    expect(second).toEqual(["10.0.0.1", "10.0.0.2"]);
    expect(harness.callCount()).toBe(1);
  });

  test("re-resolves once the TTL has elapsed", async () => {
    const harness: TestHarness = makeHarness({
      addressesByHostname: { "router.example.com": ["10.0.0.1"] },
    });

    await harness.cache.resolve("router.example.com");
    expect(harness.callCount()).toBe(1);

    // expiresAt is exclusive: at exactly now + ttl the entry is stale.
    harness.advanceClock(TTL_IN_MS);

    const result: Array<string> =
      await harness.cache.resolve("router.example.com");
    expect(result).toEqual(["10.0.0.1"]);
    expect(harness.callCount()).toBe(2);
  });

  test("negative-caches a resolution failure as an empty list within the TTL", async () => {
    const harness: TestHarness = makeHarness({ rejectAll: true });

    const first: Array<string> = await harness.cache.resolve(
      "does-not-exist.example.com",
    );
    expect(first).toEqual([]);
    expect(harness.callCount()).toBe(1);

    harness.advanceClock(TTL_IN_MS - 1);

    // Failure is cached — the resolver is not retried on every datagram.
    const second: Array<string> = await harness.cache.resolve(
      "does-not-exist.example.com",
    );
    expect(second).toEqual([]);
    expect(harness.callCount()).toBe(1);
  });

  test("retries a negative-cached hostname after the TTL", async () => {
    const harness: TestHarness = makeHarness({ rejectAll: true });

    await harness.cache.resolve("does-not-exist.example.com");
    harness.advanceClock(TTL_IN_MS);
    await harness.cache.resolve("does-not-exist.example.com");

    expect(harness.callCount()).toBe(2);
  });

  test("evicts the oldest entry at maxEntries", async () => {
    const harness: TestHarness = makeHarness({
      addressesByHostname: {
        "a.example.com": ["10.0.0.1"],
        "b.example.com": ["10.0.0.2"],
        "c.example.com": ["10.0.0.3"],
      },
      maxEntries: 2,
    });

    await harness.cache.resolve("a.example.com");
    await harness.cache.resolve("b.example.com");

    // Third entry exceeds maxEntries — the oldest ("a") is evicted.
    await harness.cache.resolve("c.example.com");
    expect(harness.callCount()).toBe(3);

    // "b" and "c" are still cached...
    await harness.cache.resolve("b.example.com");
    await harness.cache.resolve("c.example.com");
    expect(harness.callCount()).toBe(3);

    // ...but "a" was evicted, so it hits the resolver again.
    await harness.cache.resolve("a.example.com");
    expect(harness.callCount()).toBe(4);
  });

  test("keys hostnames case-insensitively", async () => {
    const harness: TestHarness = makeHarness({
      addressesByHostname: { "router.example.com": ["10.0.0.1"] },
    });

    const first: Array<string> =
      await harness.cache.resolve("Router.Example.COM");
    const second: Array<string> =
      await harness.cache.resolve("router.example.com");

    expect(first).toEqual(["10.0.0.1"]);
    expect(second).toEqual(["10.0.0.1"]);
    expect(harness.callCount()).toBe(1);

    // The resolver sees the hostname as given, not the lowercased cache key.
    expect(harness.calledWith()).toEqual(["Router.Example.COM"]);
  });

  /*
   * lookup() says whether the name was resolved at all (#10338): the
   * blocklist never blocks an address it cannot tell is the project's own,
   * so a lookup that failed must not read as a name with no address.
   */
  test("lookup() tells a name that has no address from a lookup that failed", async () => {
    let nowInMs: number = 0;
    const calls: Array<string> = [];

    const callsFor: (hostname: string) => number = (
      hostname: string,
    ): number => {
      return calls.filter((called: string): boolean => {
        return called === hostname;
      }).length;
    };

    const cache: DnsResolutionCache = new DnsResolutionCache({
      ttlInMs: TTL_IN_MS,
      failureTtlInMs: 100,
      now: () => {
        return nowInMs;
      },
      resolver: async (hostname: string): Promise<Array<string>> => {
        calls.push(hostname);

        if (hostname.startsWith("gone.")) {
          throw Object.assign(new Error(`getaddrinfo ENOTFOUND ${hostname}`), {
            code: "ENOTFOUND",
          });
        }

        if (hostname.startsWith("empty.")) {
          throw Object.assign(new Error(`getaddrinfo ENODATA ${hostname}`), {
            code: "ENODATA",
          });
        }

        if (hostname.startsWith("slow.")) {
          throw new Error(`DNS lookup for ${hostname} timed out`);
        }

        if (hostname.startsWith("busy.")) {
          throw Object.assign(new Error(`getaddrinfo EAI_AGAIN ${hostname}`), {
            code: "EAI_AGAIN",
          });
        }

        return ["10.0.0.1"];
      },
    });

    await expect(cache.lookup("router.example.com")).resolves.toEqual({
      addresses: ["10.0.0.1"],
      isResolved: true,
    });
    await expect(cache.lookup("gone.example.com")).resolves.toEqual({
      addresses: [],
      isResolved: true,
    });
    await expect(cache.lookup("empty.example.com")).resolves.toEqual({
      addresses: [],
      isResolved: true,
    });
    await expect(cache.lookup("slow.example.com")).resolves.toEqual({
      addresses: [],
      isResolved: false,
    });
    await expect(cache.lookup("busy.example.com")).resolves.toEqual({
      addresses: [],
      isResolved: false,
    });

    // A failure is kept for failureTtlInMs, and still reads as one from the cache.
    nowInMs = 99;
    await expect(cache.lookup("slow.example.com")).resolves.toEqual({
      addresses: [],
      isResolved: false,
    });
    expect(callsFor("slow.example.com")).toBe(1);

    nowInMs = 100;
    await cache.lookup("slow.example.com");
    expect(callsFor("slow.example.com")).toBe(2);

    // A name with no address is kept for the whole TTL, as an answer is.
    await cache.lookup("gone.example.com");
    expect(callsFor("gone.example.com")).toBe(1);

    // resolve() reads the addresses alone, as before.
    await expect(cache.resolve("router.example.com")).resolves.toEqual([
      "10.0.0.1",
    ]);
  });

  test("a failure is kept for the TTL unless failureTtlInMs says otherwise", async () => {
    const harness: TestHarness = makeHarness({ rejectAll: true });

    await expect(
      harness.cache.lookup("does-not-exist.example.com"),
    ).resolves.toEqual({ addresses: [], isResolved: false });

    harness.advanceClock(TTL_IN_MS - 1);
    await harness.cache.lookup("does-not-exist.example.com");
    expect(harness.callCount()).toBe(1);
  });

  test("clear() empties the cache so the next resolve hits the resolver", async () => {
    const harness: TestHarness = makeHarness({
      addressesByHostname: { "router.example.com": ["10.0.0.1"] },
    });

    await harness.cache.resolve("router.example.com");
    harness.cache.clear();
    await harness.cache.resolve("router.example.com");

    expect(harness.callCount()).toBe(2);
  });
});

/*
 * WHAT A LOOKUP COSTS THE REST OF THE SERVER (#11558). dns.lookup holds one
 * of libuv's few threads until the resolver answers, and a lookup that
 * timed out holds it still. So lookups of one name at once share one, a
 * cache may let only so many run at once - each holding its turn until the
 * resolver itself returns - a lookup's time counts from when it starts,
 * never while it waits its turn, and an answer past its TTL may answer
 * while it is looked up again behind it.
 */

interface Pending {
  hostname: string;
  answer: (addresses: Array<string>) => void;
  fail: (error: Error) => void;
}

interface HeldResolver {
  resolver: ResolveHostnameFunction;
  pending: Array<Pending>;
  asked: Array<string>;
}

// A resolver that answers when the test says, and remembers who asked.
function heldResolver(): HeldResolver {
  const pending: Array<Pending> = [];
  const asked: Array<string> = [];

  return {
    pending: pending,
    asked: asked,
    resolver: (hostname: string): Promise<Array<string>> => {
      asked.push(hostname);

      return new Promise<Array<string>>(
        (
          resolve: (addresses: Array<string>) => void,
          reject: (error: Error) => void,
        ): void => {
          pending.push({ hostname: hostname, answer: resolve, fail: reject });
        },
      );
    },
  };
}

// Lets every promise that can settle now settle.
async function settle(): Promise<void> {
  for (let round: number = 0; round < 10; round++) {
    await Promise.resolve();
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void): void => {
    setTimeout(resolve, ms);
  });
}

function noAnswer(code: string): Error {
  return Object.assign(new Error(`getaddrinfo ${code} host`), { code: code });
}

/*
 * Moves fake time on in steps, letting the promises each step settles run
 * before the next (Jest 28 has no advanceTimersByTimeAsync).
 */
async function advanceTimers(ms: number, stepMs: number = 50): Promise<void> {
  for (let elapsed: number = 0; elapsed < ms; elapsed += stepMs) {
    jest.advanceTimersByTime(Math.min(stepMs, ms - elapsed));
    await settle();
  }
}

afterEach(() => {
  jest.useRealTimers();
});

describe("lookups of one name at once", () => {
  test("share one lookup, and each caller gets its answer", async () => {
    const held: HeldResolver = heldResolver();
    const cache: DnsResolutionCache = new DnsResolutionCache({
      resolver: held.resolver,
    });

    const first: Promise<DnsResolution> = cache.lookup("core-sw.example");
    const second: Promise<DnsResolution> = cache.lookup("Core-SW.example");
    const third: Promise<Array<string>> = cache.resolve("core-sw.example");

    await settle();
    expect(held.asked).toEqual(["core-sw.example"]);

    held.pending[0]!.answer(["10.0.0.6"]);

    expect(await first).toEqual({ addresses: ["10.0.0.6"], isResolved: true });
    expect(await second).toEqual({ addresses: ["10.0.0.6"], isResolved: true });
    expect(await third).toEqual(["10.0.0.6"]);

    // And the answer is in the cache: nothing more is asked.
    expect(await cache.resolve("core-sw.example")).toEqual(["10.0.0.6"]);
    expect(held.asked).toHaveLength(1);
  });

  test("a lookup that failed is shared too, and a later one asks again", async () => {
    const held: HeldResolver = heldResolver();
    const cache: DnsResolutionCache = new DnsResolutionCache({
      resolver: held.resolver,
      failureTtlInMs: 0,
    });

    const first: Promise<DnsResolution> = cache.lookup("flaky.example");
    const second: Promise<DnsResolution> = cache.lookup("flaky.example");

    await settle();
    held.pending[0]!.fail(noAnswer("EAI_AGAIN"));

    expect(await first).toEqual({ addresses: [], isResolved: false });
    expect(await second).toEqual({ addresses: [], isResolved: false });
    expect(held.asked).toHaveLength(1);

    const third: Promise<DnsResolution> = cache.lookup("flaky.example");
    await settle();
    expect(held.asked).toHaveLength(2);

    held.pending[1]!.answer(["10.0.0.9"]);
    expect(await third).toEqual({ addresses: ["10.0.0.9"], isResolved: true });
  });

  test("other names are asked about on their own", async () => {
    const held: HeldResolver = heldResolver();
    const cache: DnsResolutionCache = new DnsResolutionCache({
      resolver: held.resolver,
    });

    const lookups: Array<Promise<DnsResolution>> = [
      cache.lookup("a.example"),
      cache.lookup("b.example"),
    ];

    await settle();
    expect(held.asked).toEqual(["a.example", "b.example"]);

    held.pending[0]!.answer(["10.0.0.1"]);
    held.pending[1]!.answer(["10.0.0.2"]);

    expect(await Promise.all(lookups)).toEqual([
      { addresses: ["10.0.0.1"], isResolved: true },
      { addresses: ["10.0.0.2"], isResolved: true },
    ]);
  });
});

describe("at most maxLookupsAtOnce lookups run at once", () => {
  test("the rest wait their turn, first come first served, and each starts as one ends", async () => {
    const held: HeldResolver = heldResolver();
    const cache: DnsResolutionCache = new DnsResolutionCache({
      resolver: held.resolver,
      maxLookupsAtOnce: 2,
    });

    const lookups: Array<Promise<Array<string>>> = [
      "a",
      "b",
      "c",
      "d",
      "e",
    ].map((letter: string): Promise<Array<string>> => {
      return cache.resolve(`${letter}.example`);
    });

    await settle();
    expect(held.asked).toEqual(["a.example", "b.example"]);
    expect(cache.getLookupsInFlight()).toEqual({ running: 2, waiting: 3 });

    held.pending[1]!.answer(["10.0.0.2"]);
    await settle();
    expect(held.asked).toEqual(["a.example", "b.example", "c.example"]);

    held.pending[0]!.answer(["10.0.0.1"]);
    await settle();
    expect(held.asked).toEqual([
      "a.example",
      "b.example",
      "c.example",
      "d.example",
    ]);

    held.pending[2]!.answer(["10.0.0.3"]);
    held.pending[3]!.answer(["10.0.0.4"]);
    await settle();
    held.pending[4]!.answer(["10.0.0.5"]);

    expect(await Promise.all(lookups)).toEqual([
      ["10.0.0.1"],
      ["10.0.0.2"],
      ["10.0.0.3"],
      ["10.0.0.4"],
      ["10.0.0.5"],
    ]);
    expect(cache.getLookupsInFlight()).toEqual({ running: 0, waiting: 0 });
  });

  test("a lookup's time counts from when it starts: none that waited its turn is taken for failed", async () => {
    const indexes: Array<string> = ["1", "2", "3", "4", "5", "6", "7", "8"];
    const cache: DnsResolutionCache = new DnsResolutionCache({
      maxLookupsAtOnce: 1,
      timeoutInMs: 200,
      // Each lookup takes 40 ms: the last waits 280 ms for its turn.
      resolver: async (hostname: string): Promise<Array<string>> => {
        await sleep(40);
        return [`10.0.0.${hostname.split(".")[0]}`];
      },
    });

    const answers: Array<DnsResolution> = await Promise.all(
      indexes.map((index: string): Promise<DnsResolution> => {
        return cache.lookup(`${index}.example`);
      }),
    );

    expect(answers).toEqual(
      indexes.map((index: string): DnsResolution => {
        return { addresses: [`10.0.0.${index}`], isResolved: true };
      }),
    );
  });

  test("a lookup that timed out holds its turn until the resolver itself returns: a wedged resolver holds no more than the bound", async () => {
    const held: HeldResolver = heldResolver();
    const cache: DnsResolutionCache = new DnsResolutionCache({
      resolver: held.resolver,
      maxLookupsAtOnce: 1,
      timeoutInMs: 20,
    });

    const wedged: Promise<DnsResolution> = cache.lookup("wedged.example");
    const next: Promise<DnsResolution> = cache.lookup("next.example");

    // The first is answered as failed once its time is up...
    expect(await wedged).toEqual({ addresses: [], isResolved: false });

    // ...yet its resolver still runs, so the next has not started.
    await sleep(60);
    expect(held.asked).toEqual(["wedged.example"]);
    expect(cache.getLookupsInFlight()).toEqual({ running: 1, waiting: 1 });

    // Once the resolver returns, the turn passes on.
    held.pending[0]!.answer(["10.0.0.1"]);
    await settle();
    expect(held.asked).toEqual(["wedged.example", "next.example"]);

    held.pending[1]!.answer(["10.0.0.2"]);
    expect(await next).toEqual({ addresses: ["10.0.0.2"], isResolved: true });
  });

  test(`a resolver that never returns gives its turn back after ${MAX_DNS_LOOKUP_HOLD_MS} ms`, async () => {
    jest.useFakeTimers();

    const held: HeldResolver = heldResolver();
    const cache: DnsResolutionCache = new DnsResolutionCache({
      resolver: held.resolver,
      maxLookupsAtOnce: 1,
    });

    const wedged: Promise<DnsResolution> = cache.lookup("wedged.example");
    const next: Promise<DnsResolution> = cache.lookup("next.example");

    await settle();
    await advanceTimers(DEFAULT_DNS_LOOKUP_TIMEOUT_MS);
    expect(await wedged).toEqual({ addresses: [], isResolved: false });

    await advanceTimers(
      MAX_DNS_LOOKUP_HOLD_MS - DEFAULT_DNS_LOOKUP_TIMEOUT_MS - 1,
    );
    expect(held.asked).toEqual(["wedged.example"]);

    await advanceTimers(1);
    expect(held.asked).toEqual(["wedged.example", "next.example"]);

    held.pending[1]!.answer(["10.0.0.2"]);
    expect(await next).toEqual({ addresses: ["10.0.0.2"], isResolved: true });

    // The wedged one returning at last frees nothing twice.
    held.pending[0]!.answer(["10.0.0.1"]);
    await settle();
    expect(cache.getLookupsInFlight()).toEqual({ running: 0, waiting: 0 });
  });

  test("a resolver that throws as it is called is a failure, never a throw, and gives its turn back", async () => {
    let calls: number = 0;
    const cache: DnsResolutionCache = new DnsResolutionCache({
      maxLookupsAtOnce: 1,
      resolver: (): Promise<Array<string>> => {
        calls++;

        if (calls === 1) {
          throw new Error("resolver broke");
        }

        return Promise.resolve(["10.0.0.2"]);
      },
    });

    await expect(cache.lookup("broken.example")).resolves.toEqual({
      addresses: [],
      isResolved: false,
    });
    await expect(cache.lookup("fine.example")).resolves.toEqual({
      addresses: ["10.0.0.2"],
      isResolved: true,
    });
  });

  test("unbounded unless said, as every other cache of the server has been", async () => {
    const held: HeldResolver = heldResolver();
    const cache: DnsResolutionCache = new DnsResolutionCache({
      resolver: held.resolver,
    });

    const lookups: Array<Promise<Array<string>>> = Array.from(
      { length: 20 },
      (_: unknown, index: number): Promise<Array<string>> => {
        return cache.resolve(`device-${index}.example`);
      },
    );

    await settle();
    expect(held.asked).toHaveLength(20);

    for (const pending of held.pending) {
      pending.answer(["10.0.0.1"]);
    }

    await Promise.all(lookups);
  });
});

describe("an answer past its TTL, with staleTtlInMs", () => {
  function staleCache(
    resolver: ResolveHostnameFunction,
    now: () => number,
  ): DnsResolutionCache {
    return new DnsResolutionCache({
      ttlInMs: 1000,
      staleTtlInMs: 1000,
      failureTtlInMs: 100,
      resolver: resolver,
      now: now,
    });
  }

  // A name resolved once, at 0, to 10.0.0.6.
  async function resolvedOnce(
    held: HeldResolver,
    cache: DnsResolutionCache,
  ): Promise<void> {
    const first: Promise<DnsResolution> = cache.lookup("core-sw.example");
    await settle();
    held.pending[0]!.answer(["10.0.0.6"]);
    await first;
  }

  test("answers at once while the name is looked up again behind it, then the new answer answers", async () => {
    let nowInMs: number = 0;
    const held: HeldResolver = heldResolver();
    const cache: DnsResolutionCache = staleCache(held.resolver, () => {
      return nowInMs;
    });

    await resolvedOnce(held, cache);
    nowInMs = 1000;

    // Past its TTL: the answer it had, at once, and a lookup behind it.
    expect(await cache.lookup("core-sw.example")).toEqual({
      addresses: ["10.0.0.6"],
      isResolved: true,
    });
    await settle();
    expect(held.asked).toHaveLength(2);

    // Read again while that runs: still the answer it had, nothing more asked.
    expect(await cache.resolve("core-sw.example")).toEqual(["10.0.0.6"]);
    expect(held.asked).toHaveLength(2);

    // The device was given another address: from now on, that one.
    held.pending[1]!.answer(["10.0.0.60"]);
    await settle();
    expect(await cache.resolve("core-sw.example")).toEqual(["10.0.0.60"]);
    expect(held.asked).toHaveLength(2);
  });

  test("a refresh that gets no answer keeps the answer it had, and is not tried again for failureTtlInMs", async () => {
    let nowInMs: number = 0;
    const held: HeldResolver = heldResolver();
    const cache: DnsResolutionCache = staleCache(held.resolver, () => {
      return nowInMs;
    });

    await resolvedOnce(held, cache);

    nowInMs = 1000;
    await cache.lookup("core-sw.example");
    await settle();
    held.pending[1]!.fail(noAnswer("EAI_AGAIN"));
    await settle();

    // The resolver did not answer: the device keeps its address.
    nowInMs = 1050;
    expect(await cache.lookup("core-sw.example")).toEqual({
      addresses: ["10.0.0.6"],
      isResolved: true,
    });
    expect(held.asked).toHaveLength(2);

    // After failureTtlInMs it is tried again, still answering as it was.
    nowInMs = 1100;
    expect(await cache.resolve("core-sw.example")).toEqual(["10.0.0.6"]);
    await settle();
    expect(held.asked).toHaveLength(3);
    held.pending[2]!.fail(noAnswer("EAI_AGAIN"));
    await settle();

    // Once its stale time is up too, it is looked up before it answers.
    nowInMs = 2000;
    const late: Promise<DnsResolution> = cache.lookup("core-sw.example");
    await settle();
    expect(held.asked).toHaveLength(4);
    held.pending[3]!.fail(noAnswer("EAI_AGAIN"));
    expect(await late).toEqual({ addresses: [], isResolved: false });
  });

  test("a name that no longer exists is an answer: it replaces the stale one", async () => {
    let nowInMs: number = 0;
    const held: HeldResolver = heldResolver();
    const cache: DnsResolutionCache = staleCache(held.resolver, () => {
      return nowInMs;
    });

    await resolvedOnce(held, cache);

    nowInMs = 1000;
    await cache.lookup("core-sw.example");
    await settle();
    held.pending[1]!.fail(noAnswer("ENOTFOUND"));
    await settle();

    expect(await cache.lookup("core-sw.example")).toEqual({
      addresses: [],
      isResolved: true,
    });
  });

  test("a failure is never answered stale: past failureTtlInMs it is asked again before it answers", async () => {
    let nowInMs: number = 0;
    const held: HeldResolver = heldResolver();
    const cache: DnsResolutionCache = staleCache(held.resolver, () => {
      return nowInMs;
    });

    const first: Promise<DnsResolution> = cache.lookup("flaky.example");
    await settle();
    held.pending[0]!.fail(noAnswer("EAI_AGAIN"));
    expect(await first).toEqual({ addresses: [], isResolved: false });

    nowInMs = 100;
    const second: Promise<DnsResolution> = cache.lookup("flaky.example");
    await settle();
    expect(held.asked).toHaveLength(2);
    held.pending[1]!.answer(["10.0.0.9"]);
    expect(await second).toEqual({ addresses: ["10.0.0.9"], isResolved: true });
  });

  test("without staleTtlInMs, an answer past its TTL is looked up again before it answers", async () => {
    let nowInMs: number = 0;
    const held: HeldResolver = heldResolver();
    const cache: DnsResolutionCache = new DnsResolutionCache({
      ttlInMs: 1000,
      resolver: held.resolver,
      now: () => {
        return nowInMs;
      },
    });

    await resolvedOnce(held, cache);

    nowInMs = 1000;
    const second: Promise<DnsResolution> = cache.lookup("core-sw.example");
    await settle();
    held.pending[1]!.answer(["10.0.0.60"]);
    expect(await second).toEqual({
      addresses: ["10.0.0.60"],
      isResolved: true,
    });
  });
});

describe("how many lookups the threadpool can spare", () => {
  test("libuv's pool: UV_THREADPOOL_SIZE, four when unset or unreadable, at most 1024", () => {
    expect(getThreadpoolSize(undefined)).toBe(4);
    expect(getThreadpoolSize("")).toBe(4);
    expect(getThreadpoolSize("abc")).toBe(4);
    expect(getThreadpoolSize("0")).toBe(4);
    expect(getThreadpoolSize("-3")).toBe(4);
    expect(getThreadpoolSize("16")).toBe(16);
    expect(getThreadpoolSize(" 8 ")).toBe(8);
    expect(getThreadpoolSize("5000")).toBe(1024);
  });

  test("a cache that guards the pool takes half of it, at least one and at most two", () => {
    expect(MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE).toBe(
      Math.max(1, Math.min(2, Math.floor(getThreadpoolSize() / 2))),
    );
  });

  test.each([
    ["1", 1],
    ["2", 1],
    ["4", 2],
    ["5", 2],
    ["16", 2],
    ["64", 2],
  ])(
    "with UV_THREADPOOL_SIZE=%s, %i at once: an App sized for many CPUs (#12172) still looks names up two at a time",
    (poolSize: string, atOnce: number) => {
      const previous: string | undefined = process.env["UV_THREADPOOL_SIZE"];
      process.env["UV_THREADPOOL_SIZE"] = poolSize;

      try {
        jest.isolateModules(() => {
          const fresh: { MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE: number } =
            jest.requireActual(
              "../../../../Server/Utils/Monitor/DnsResolutionCache",
            ) as { MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE: number };

          expect(fresh.MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE).toBe(atOnce);
        });
      } finally {
        if (previous === undefined) {
          delete process.env["UV_THREADPOOL_SIZE"];
        } else {
          process.env["UV_THREADPOOL_SIZE"] = previous;
        }
      }
    },
  );

  test("a turn handed back twice frees one turn", async () => {
    const turns: DnsLookupTurns = new DnsLookupTurns(1);

    const release: () => void = await turns.take();
    const waiting: Promise<() => void> = turns.take();

    expect(turns.getInUse()).toBe(1);
    expect(turns.getWaiting()).toBe(1);

    release();
    release();

    const second: () => void = await waiting;
    expect(turns.getInUse()).toBe(1);
    expect(turns.getWaiting()).toBe(0);

    second();
    expect(turns.getInUse()).toBe(0);
  });
});
