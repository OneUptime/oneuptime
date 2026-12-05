// Set required env vars before importing anything that pulls Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.com";
process.env["PROBE_KEY"] = "test-probe-key";

import { describe, expect, jest, test } from "@jest/globals";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      error: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
    },
  };
});

import { SpyInstance } from "jest-mock";
import { ExpiringCache } from "../../../../Utils/Monitors/CertificateRevocation/CertificateRevocationChecker";
import OldestKeyMap from "Common/Utils/OldestKeyMap";
import { SeededRandom, seededRandom } from "Common/Tests/Helpers/SeededRandom";

/*
 * The cache the revocation checker keeps its OCSP answers (10,000 at most)
 * and CRLs (2,000, in PROBE_CRL_CACHE_MAX_MB) in. Reading a current entry
 * makes it the most recently used, and when a new entry would not fit the
 * one used longest ago goes first (#12306): it let the first kept go first,
 * so a probe whose CRLs did not all fit let go of each just before it was
 * needed again, and downloaded a CRL on nearly every check. It evicts
 * through OldestKeyMap's oldestKey() (issue #6840), never keys().next().
 * These hold it to a plain Map that does the same, read for read, and to
 * its limits and expiry.
 */

const NEVER: number = Number.POSITIVE_INFINITY;

function lengthOf(value: string): number {
  return value.length;
}

describe("ExpiringCache's limits", () => {
  test("keeps at most maxEntries, letting the one used longest ago go first", () => {
    const cache: ExpiringCache<string> = new ExpiringCache<string>(3);

    for (const key of ["a", "b", "c", "d"]) {
      cache.set(key, `value of ${key}`, NEVER);
    }

    expect(cache.get("a")).toBeUndefined();
    expect(
      ["b", "c", "d"].map((key: string): string | undefined => {
        return cache.get(key);
      }),
    ).toEqual(["value of b", "value of c", "value of d"]);

    cache.set("e", "value of e", NEVER);

    expect(cache.get("b")).toBeUndefined();
    expect(cache.get("e")).toBe("value of e");
  });

  test("reading an entry makes it the most recently used, so it stays while others go", () => {
    const cache: ExpiringCache<string> = new ExpiringCache<string>(3);

    cache.set("hot", "hot", NEVER);
    cache.set("b", "b", NEVER);
    cache.set("c", "c", NEVER);

    // Read before each write: the entry kept first is never the one to go.
    for (const key of ["d", "e", "f", "g"]) {
      expect(cache.get("hot")).toBe("hot");
      cache.set(key, key, NEVER);
    }

    expect(cache.get("hot")).toBe("hot");
    expect(cache.get("b")).toBeUndefined();
    expect(cache.get("c")).toBeUndefined();
    expect(cache.get("d")).toBeUndefined();
    expect(cache.get("e")).toBeUndefined();
    expect(cache.get("f")).toBe("f");
    expect(cache.get("g")).toBe("g");
  });

  test("a key written again is the newest, with its new value, and is not evicted twice", () => {
    const cache: ExpiringCache<string> = new ExpiringCache<string>(3);

    cache.set("a", "first a", NEVER);
    cache.set("b", "b", NEVER);
    cache.set("c", "c", NEVER);
    cache.set("a", "second a", NEVER);
    cache.set("d", "d", NEVER);

    // b was used longest ago once a was written again.
    expect(cache.getEntryCount()).toBe(3);
    expect(cache.get("b")).toBeUndefined();

    // Read in this order, a is now the one used longest ago.
    expect(cache.get("a")).toBe("second a");
    expect(cache.get("c")).toBe("c");
    expect(cache.get("d")).toBe("d");

    cache.set("e", "e", NEVER);

    expect(cache.get("a")).toBeUndefined();
    expect(cache.get("c")).toBe("c");
    expect(cache.getEntryCount()).toBe(3);
  });

  test("a size budget lets the one used longest ago go until the new value fits", () => {
    const cache: ExpiringCache<string> = new ExpiringCache<string>(
      100,
      lengthOf,
      10,
    );

    cache.set("a", "aaaa", NEVER);
    cache.set("b", "bbbb", NEVER);
    // 4 + 4 + 4 is over 10: a goes.
    cache.set("c", "cccc", NEVER);

    expect(cache.get("a")).toBeUndefined();
    expect(cache.get("b")).toBe("bbbb");
    expect(cache.get("c")).toBe("cccc");
    expect(cache.getTotalSize()).toBe(8);

    // 9 fits only alone: b and c go.
    cache.set("d", "ddddddddd", NEVER);

    expect(cache.get("b")).toBeUndefined();
    expect(cache.get("c")).toBeUndefined();
    expect(cache.get("d")).toBe("ddddddddd");

    // A value of no size fits beside it.
    cache.set("e", "", NEVER);

    expect(cache.get("d")).toBe("ddddddddd");
    expect(cache.get("e")).toBe("");
    expect(cache.getTotalSize()).toBe(9);
  });

  test("a value over the whole budget is not kept, and lets nothing else go", () => {
    const cache: ExpiringCache<string> = new ExpiringCache<string>(
      100,
      lengthOf,
      10,
    );

    cache.set("small", "ssss", NEVER);
    cache.set("huge", "x".repeat(11), NEVER);

    expect(cache.get("huge")).toBeUndefined();
    // It used to empty the cache on its way to not being kept.
    expect(cache.get("small")).toBe("ssss");
    expect(cache.getTotalSize()).toBe(4);

    // Nothing of it was counted: the rest of the budget is free.
    cache.set("rest", "y".repeat(6), NEVER);

    expect(cache.get("small")).toBe("ssss");
    expect(cache.get("rest")).toBe("y".repeat(6));
  });

  test("a value too large to keep replaces the one kept under its key", () => {
    const cache: ExpiringCache<string> = new ExpiringCache<string>(
      100,
      lengthOf,
      10,
    );

    cache.set("list", "old", NEVER);
    cache.set("list", "x".repeat(11), NEVER);

    // The old value is out of date: it is not answered in the new one's place.
    expect(cache.get("list")).toBeUndefined();
    expect(cache.getTotalSize()).toBe(0);
  });

  test("a value written again counts only its new size", () => {
    const cache: ExpiringCache<string> = new ExpiringCache<string>(
      100,
      lengthOf,
      10,
    );

    cache.set("a", "aaaaaaaa", NEVER);
    cache.set("a", "aa", NEVER);
    // 2 + 8 fits only if a's first 8 were let go of.
    cache.set("b", "bbbbbbbb", NEVER);

    expect(cache.get("a")).toBe("aa");
    expect(cache.get("b")).toBe("bbbbbbbb");
    expect(cache.getTotalSize()).toBe(10);
  });
});

describe("ExpiringCache's expiry", () => {
  test("an entry past its time is gone, and the room it took is free again", () => {
    const cache: ExpiringCache<string> = new ExpiringCache<string>(
      100,
      lengthOf,
      10,
    );

    cache.set("expired", "eeeeee", Date.now() - 1);
    cache.set("current", "cccc", NEVER);

    expect(cache.get("expired")).toBeUndefined();

    // The 6 the expired entry took are free: current stays.
    cache.set("next", "nnnnnn", NEVER);

    expect(cache.get("current")).toBe("cccc");
    expect(cache.get("next")).toBe("nnnnnn");
  });

  test("an entry is current until its time, and gone at it", () => {
    const now: SpyInstance<typeof Date.now> = jest.spyOn(Date, "now");

    try {
      now.mockReturnValue(1000);

      const cache: ExpiringCache<string> = new ExpiringCache<string>(10);

      cache.set("a", "a", 2000);

      now.mockReturnValue(1999);
      expect(cache.get("a")).toBe("a");

      now.mockReturnValue(2000);
      expect(cache.get("a")).toBeUndefined();

      // Gone for good, even if the clock went back.
      now.mockReturnValue(1000);
      expect(cache.get("a")).toBeUndefined();
    } finally {
      now.mockRestore();
    }
  });

  test("lookup answers an entry past its time without letting it go, and only a current one becomes the newest", () => {
    const now: SpyInstance<typeof Date.now> = jest.spyOn(Date, "now");

    try {
      now.mockReturnValue(1000);

      const cache: ExpiringCache<string> = new ExpiringCache<string>(3);

      cache.set("stale", "stale", 1500);
      cache.set("b", "b", NEVER);
      cache.set("c", "c", NEVER);

      now.mockReturnValue(2000);

      expect(cache.lookup("stale")).toEqual({
        value: "stale",
        isExpired: true,
      });
      // Still kept: asked about again, it is still there.
      expect(cache.lookup("stale")).toEqual({
        value: "stale",
        isExpired: true,
      });
      expect(cache.getEntryCount()).toBe(3);
      expect(cache.lookup("missing")).toBeUndefined();

      // A current entry looked up is the newest; one past its time is not.
      expect(cache.lookup("b")).toEqual({ value: "b", isExpired: false });
      cache.set("d", "d", NEVER);

      expect(cache.lookup("stale")).toBeUndefined();

      cache.set("e", "e", NEVER);

      expect(cache.lookup("c")).toBeUndefined();
      expect(cache.lookup("b")).toEqual({ value: "b", isExpired: false });
    } finally {
      now.mockRestore();
    }
  });

  test("clear() lets go of every entry and of the size they took", () => {
    const cache: ExpiringCache<string> = new ExpiringCache<string>(
      3,
      lengthOf,
      10,
    );

    cache.set("a", "aaaaa", NEVER);
    cache.set("b", "bbbbb", NEVER);
    cache.clear();

    expect(cache.get("a")).toBeUndefined();
    expect(cache.get("b")).toBeUndefined();
    expect(cache.getEntryCount()).toBe(0);
    expect(cache.getTotalSize()).toBe(0);

    cache.set("c", "c".repeat(10), NEVER);

    expect(cache.get("c")).toBe("c".repeat(10));
  });
});

describe("ExpiringCache's onLetGoEarly", () => {
  test("hears of each current value let go of to make room, and of a value too large to keep", () => {
    const now: SpyInstance<typeof Date.now> = jest.spyOn(Date, "now");
    const letGo: Array<string> = [];

    try {
      now.mockReturnValue(1000);

      const cache: ExpiringCache<string> = new ExpiringCache<string>(
        3,
        lengthOf,
        10,
        (value: string): void => {
          letGo.push(value);
        },
      );

      cache.set("stale", "s", 1500);
      cache.set("a", "aaa", NEVER);
      cache.set("b", "bbb", NEVER);

      now.mockReturnValue(2000);

      // The entry past its time goes first, and is no loss: it is not heard of.
      cache.set("c", "ccc", NEVER);

      expect(letGo).toEqual([]);

      // Over the count: a goes, still current.
      cache.set("d", "d", NEVER);

      expect(letGo).toEqual(["aaa"]);

      // Over the count, then over the size: b goes, then c.
      cache.set("e", "eeeeeeee", NEVER);

      expect(letGo).toEqual(["aaa", "bbb", "ccc"]);

      // Too large to keep at all.
      cache.set("f", "f".repeat(11), NEVER);

      expect(letGo).toEqual(["aaa", "bbb", "ccc", "f".repeat(11)]);

      // A value replaced under its own key, or one cleared, is not let go of early.
      cache.set("d", "dd", NEVER);
      cache.clear();

      expect(letGo).toEqual(["aaa", "bbb", "ccc", "f".repeat(11)]);
    } finally {
      now.mockRestore();
    }
  });
});

describe("ExpiringCache evicts through OldestKeyMap", () => {
  test("its entries are an OldestKeyMap", () => {
    const cache: ExpiringCache<string> = new ExpiringCache<string>(3);

    expect(cache["entries"]).toBeInstanceOf(OldestKeyMap);
  });

  test("a full cache the size of the OCSP cache keeps exactly the newest entries", () => {
    const capacity: number = 10000;
    const writes: number = 5 * capacity;
    const cache: ExpiringCache<number> = new ExpiringCache<number>(capacity);

    for (let index: number = 0; index < writes; index++) {
      cache.set(`key-${index}`, index, NEVER);
    }

    expect(cache["entries"].size).toBe(capacity);
    expect(cache.get(`key-${writes - capacity - 1}`)).toBeUndefined();
    expect(cache.get(`key-${writes - capacity}`)).toBe(writes - capacity);
    expect(cache.get(`key-${writes - 1}`)).toBe(writes - 1);
  });

  test("a full cache keeps the entries read in turn between its writes, and lets the others go", () => {
    const capacity: number = 2000;
    const hotEntries: number = capacity / 2;
    const cache: ExpiringCache<number> = new ExpiringCache<number>(capacity);
    let misses: number = 0;

    /*
     * Half the entries read in turn, one before each write of an entry
     * read once, as the CRLs a probe's monitors use are among those few
     * use. Letting the first kept go first, every one of them was let go.
     */
    for (let index: number = 0; index < 5 * capacity; index++) {
      if (index >= hotEntries) {
        const hot: number = index % hotEntries;

        misses += cache.get(`hot-${hot}`) === hot ? 0 : 1;
      }

      cache.set(
        index < hotEntries ? `hot-${index}` : `cold-${index}`,
        index,
        NEVER,
      );
    }

    expect(misses).toBe(0);
    expect(cache.getEntryCount()).toBe(capacity);
    expect(cache.get(`cold-${5 * capacity - hotEntries - 1}`)).toBeUndefined();
    expect(cache.get(`cold-${5 * capacity - 1}`)).toBe(5 * capacity - 1);
  });

  /*
   * The cache as it is meant to be, on a plain Map evicting with
   * keys().next(): what the cache must answer, read for read. Here in the
   * test only - the product's code may not evict this way
   * (OldestKeyEvictionGuard).
   */
  class PlainMapCache {
    private readonly entries: Map<
      string,
      { value: string; expiresAt: number; size: number }
    > = new Map<string, { value: string; expiresAt: number; size: number }>();
    private totalSize: number = 0;
    public readonly letGo: Array<string> = [];

    public constructor(
      private readonly maxEntries: number,
      private readonly maxTotalSize: number,
    ) {}

    public get(key: string, now: number): string | undefined {
      const entry:
        | { value: string; expiresAt: number; size: number }
        | undefined = this.entries.get(key);

      if (!entry) {
        return undefined;
      }

      if (entry.expiresAt <= now) {
        this.delete(key);
        return undefined;
      }

      this.entries.delete(key);
      this.entries.set(key, entry);

      return entry.value;
    }

    public lookup(
      key: string,
      now: number,
    ): { value: string; isExpired: boolean } | undefined {
      const entry:
        | { value: string; expiresAt: number; size: number }
        | undefined = this.entries.get(key);

      if (!entry) {
        return undefined;
      }

      if (entry.expiresAt > now) {
        this.entries.delete(key);
        this.entries.set(key, entry);
      }

      return { value: entry.value, isExpired: entry.expiresAt <= now };
    }

    public set(
      key: string,
      value: string,
      expiresAt: number,
      now: number,
    ): void {
      this.delete(key);

      if (value.length > this.maxTotalSize) {
        this.letGo.push(value);
        return;
      }

      while (
        this.entries.size > 0 &&
        (this.entries.size >= this.maxEntries ||
          this.totalSize + value.length > this.maxTotalSize)
      ) {
        const oldestKey: string = this.entries.keys().next().value as string;
        const oldest: { value: string; expiresAt: number } = this.entries.get(
          oldestKey,
        ) as { value: string; expiresAt: number };

        this.delete(oldestKey);

        if (oldest.expiresAt > now) {
          this.letGo.push(oldest.value);
        }
      }

      this.entries.set(key, {
        value: value,
        expiresAt: expiresAt,
        size: value.length,
      });
      this.totalSize += value.length;
    }

    public clear(): void {
      this.entries.clear();
      this.totalSize = 0;
    }

    public getEntryCount(): number {
      return this.entries.size;
    }

    public getTotalSize(): number {
      return this.totalSize;
    }

    private delete(key: string): void {
      const entry: { size: number } | undefined = this.entries.get(key);

      if (entry) {
        this.totalSize -= entry.size;
        this.entries.delete(key);
      }
    }
  }

  test.each([
    { seed: 6840, maxEntries: 8, maxTotalSize: 20, keys: 24 },
    { seed: 6841, maxEntries: 3, maxTotalSize: 1000, keys: 10 },
    { seed: 6842, maxEntries: 64, maxTotalSize: 400, keys: 100 },
    { seed: 12306, maxEntries: 40, maxTotalSize: 120, keys: 60 },
  ])(
    "answers every read as a plain Map evicting the one used longest ago does (seed $seed: $maxEntries entries, size $maxTotalSize, $keys keys)",
    (scenario: {
      seed: number;
      maxEntries: number;
      maxTotalSize: number;
      keys: number;
    }) => {
      const random: SeededRandom = seededRandom(scenario.seed);
      const now: SpyInstance<typeof Date.now> = jest.spyOn(Date, "now");
      const letGo: Array<string> = [];
      const cache: ExpiringCache<string> = new ExpiringCache<string>(
        scenario.maxEntries,
        lengthOf,
        scenario.maxTotalSize,
        (value: string): void => {
          letGo.push(value);
        },
      );
      const reference: PlainMapCache = new PlainMapCache(
        scenario.maxEntries,
        scenario.maxTotalSize,
      );
      const mismatches: Array<string> = [];
      let clock: number = 1000;
      let reads: number = 0;
      let hits: number = 0;
      let expiredLookups: number = 0;

      try {
        for (let step: number = 0; step < 20000; step++) {
          clock += random(3);
          now.mockReturnValue(clock);

          const key: string = `key-${random(scenario.keys)}`;
          const pick: number = random(100);

          if (pick < 45) {
            // Now and then a value too large to keep.
            const value: string =
              random(50) === 0
                ? "x".repeat(scenario.maxTotalSize + 1)
                : "v".repeat(random(8)) + step;
            // Some entries outlive the run, some go within a few steps.
            const expiresAt: number =
              random(4) === 0 ? NEVER : clock + random(60);

            cache.set(key, value, expiresAt);
            reference.set(key, value, expiresAt, clock);
          } else if (pick < 75) {
            const answer: string | undefined = cache.get(key);
            const expected: string | undefined = reference.get(key, clock);

            reads++;
            hits += expected === undefined ? 0 : 1;

            if (answer !== expected) {
              mismatches.push(
                `step ${step}: get ${key} read ${String(answer)}, the plain Map read ${String(expected)}`,
              );
            }
          } else if (pick < 99) {
            const answer: string = JSON.stringify(cache.lookup(key));
            const expected: { value: string; isExpired: boolean } | undefined =
              reference.lookup(key, clock);

            expiredLookups += expected?.isExpired ? 1 : 0;

            if (answer !== JSON.stringify(expected)) {
              mismatches.push(
                `step ${step}: lookup ${key} read ${answer}, the plain Map read ${JSON.stringify(expected)}`,
              );
            }
          } else {
            cache.clear();
            reference.clear();
          }

          if (
            cache.getEntryCount() !== reference.getEntryCount() ||
            cache.getTotalSize() !== reference.getTotalSize()
          ) {
            mismatches.push(
              `step ${step}: ${cache.getEntryCount()} entries of size ${cache.getTotalSize()}, the plain Map ${reference.getEntryCount()} of ${reference.getTotalSize()}`,
            );
          }
        }
      } finally {
        now.mockRestore();
      }

      expect(mismatches.slice(0, 5)).toEqual([]);
      expect(letGo).toEqual(reference.letGo);
      // Every kind of answer was compared, many times over.
      expect(reads).toBeGreaterThan(4000);
      expect(hits).toBeGreaterThan(400);
      expect(reads - hits).toBeGreaterThan(400);
      expect(expiredLookups).toBeGreaterThan(10);
      expect(letGo.length).toBeGreaterThan(50);
    },
  );
});
