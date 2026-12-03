import OldestKeyCursor from "../../Utils/OldestKeyCursor";
import Telemetry from "../Utils/Telemetry";
import AppMetrics from "../Utils/Telemetry/AppMetrics";

interface CacheEntry<T> {
  value: T;
  expiresAt: number;
}

/*
 * How often, at most, a cache looks through its entries for expired ones,
 * on a read or a write. An expired entry can never be read again, yet it
 * used to stay in memory until a read of its own key or until enough newer
 * entries pushed it out - for a 15-second status page overview, until 500
 * newer overviews had been built.
 *
 * A sweep reads the entries in the order they were written, and when they
 * also expire in that order - a cache written with one TTL, as most are -
 * it stops at the first one still live: it reads the entries that expired
 * and one more (#12179). A busy cache with one TTL has something expire
 * every second, so it walked every entry every second, about 0.1 ms at
 * 10,000 entries (0.2 ms at the 90th percentile) inside whichever request
 * came by; stopping early takes about 2 microseconds. A cache whose entries
 * do not expire in the order written - a short TTL for a failed read beside
 * a long one for a found row - reads them all, as before, until the entries
 * it keeps expire in order again.
 */
export const EXPIRED_ENTRY_SWEEP_INTERVAL_MS: number = 1_000;

/**
 * Bounded, in-process TTL cache. Entries expire after their TTL - a read
 * past it misses and drops the entry, and expired entries are swept out at
 * most once per EXPIRED_ENTRY_SWEEP_INTERVAL_MS on any read or write - and
 * the oldest entry is evicted when capacity is reached (Map preserves
 * insertion order, which we use as a coarse LRU on writes).
 *
 * The sweep drops only entries that can no longer be read, before a write
 * makes room, so a read returns the same value it did without it: a cache
 * that is full of expired entries no longer evicts a live one to make room.
 *
 * A cache full of live entries finds its oldest through one iterator kept
 * between writes (Utils/OldestKeyCursor), not a new keys().next() per write,
 * which walked past every slot evicted before it: about 10 microseconds a
 * write at 10,000 entries, against under one. The entry evicted is the same.
 * The iterator lives only from one evicting write to the next: any other
 * change to the store lets it go (see oldestKeys).
 *
 * Each process holds its own copy — there is no cross-process invalidation.
 * Callers that need stronger consistency should pair the TTL with an explicit
 * `delete()` on writes to the underlying data.
 */
export default class InMemoryTTLCache<T> {
  private store: Map<string, CacheEntry<T>> = new Map();
  /*
   * The oldest entry of a full cache, from one iterator kept between
   * evicting writes. Every other change to the store lets the iterator go
   * (forgetOldest): an iterator that stops moving keeps every table the Map
   * is rebuilt into after it alive, with the entries each one held, until it
   * next moves - so a cache that filled once and then churned below its
   * limit held on to everything it stored, and expired entries the sweep
   * dropped stayed in memory. A write that evicts moves it, which lets go of
   * any table before.
   */
  private oldestKeys: OldestKeyCursor<string> = new OldestKeyCursor<string>(
    this.store,
  );
  private maxEntries: number;
  private lastSweepAt: number = Number.NEGATIVE_INFINITY;
  /*
   * Lower bound on the earliest expiresAt currently stored. When `now` has
   * not passed it, no entry can be expired so the periodic O(N) sweep skips
   * walking the map in O(1).
   */
  private earliestExpiresAt: number = Number.POSITIVE_INFINITY;
  /*
   * Whether the entries expire in the order the store holds them - the order
   * they were last written in, since a write moves its key to the end: true
   * while no write has expired earlier than the one before it, as in a cache
   * written with one TTL on a clock that does not go back. Then a sweep stops
   * at the first entry still live, since none after it can have expired.
   * Taking entries out never breaks the order. A write that expires before
   * the last does, until the store is empty again or a sweep that read every
   * entry finds the order holds again.
   */
  private inExpiryOrder: boolean = true;
  // When the entry written last expires.
  private lastWrittenExpiresAt: number = Number.NEGATIVE_INFINITY;

  public constructor(maxEntries: number = 10_000) {
    this.maxEntries = maxEntries;
  }

  public set(key: string, value: T, ttlMs: number): void {
    const now: number = Date.now();

    this.sweepExpiredEntriesWhenDue(now);

    if (this.store.size >= this.maxEntries && !this.store.has(key)) {
      const oldest: string | undefined = this.oldestKeys.takeOldest();
      if (oldest !== undefined) {
        this.store.delete(oldest);
        InMemoryTTLCache.recordEviction("capacity", 1);
      }
    } else {
      // A write that evicts nothing: a new key, or one written again.
      this.forgetOldest();
    }
    const expiresAt: number = now + ttlMs;
    this.store.delete(key);
    if (this.store.size === 0) {
      // Alone in the store, an entry is in order whatever was written before.
      this.inExpiryOrder = true;
    } else if (expiresAt < this.lastWrittenExpiresAt) {
      this.inExpiryOrder = false;
    }
    this.store.set(key, { value, expiresAt });
    this.lastWrittenExpiresAt = expiresAt;
    if (expiresAt < this.earliestExpiresAt) {
      this.earliestExpiresAt = expiresAt;
    }
  }

  public get(key: string): T | undefined {
    const now: number = Date.now();

    this.sweepExpiredEntriesWhenDue(now);

    const entry: CacheEntry<T> | undefined = this.store.get(key);
    if (!entry) {
      InMemoryTTLCache.recordRequest("miss");
      return undefined;
    }
    if (now > entry.expiresAt) {
      this.removeEntry(key);
      InMemoryTTLCache.recordEviction("ttl", 1);
      InMemoryTTLCache.recordRequest("miss");
      return undefined;
    }
    InMemoryTTLCache.recordRequest("hit");
    return entry.value;
  }

  public has(key: string): boolean {
    return this.get(key) !== undefined;
  }

  public delete(key: string): void {
    this.removeEntry(key);
  }

  // Deletes every entry whose key starts with `prefix`.
  public deleteByPrefix(prefix: string): void {
    for (const key of Array.from(this.store.keys())) {
      if (key.startsWith(prefix)) {
        this.removeEntry(key);
      }
    }
  }

  /*
   * Deletes every entry whose value (or key) matches: what a cache keyed by
   * one thing forgets about another its values name - every session of one
   * person, in a cache keyed by session (UserSessionService). One pass over
   * the entries, for a change that is rare; a read never pays for it.
   */
  public deleteWhere(predicate: (value: T, key: string) => boolean): void {
    for (const [key, entry] of Array.from(this.store.entries())) {
      if (predicate(entry.value, key)) {
        this.removeEntry(key);
      }
    }
  }

  public clear(): void {
    this.store.clear();
    this.earliestExpiresAt = Number.POSITIVE_INFINITY;
    this.inExpiryOrder = true;
    this.lastWrittenExpiresAt = Number.NEGATIVE_INFINITY;
    this.forgetOldest();
  }

  public size(): number {
    return this.store.size;
  }

  /*
   * Drops every entry whose TTL has passed - exactly the entries a read
   * would already miss - once EXPIRED_ENTRY_SWEEP_INTERVAL_MS has gone by
   * since the last sweep. A clock that moved backwards sweeps at once rather
   * than waiting for it to catch up. Entries in expiry order are read up to
   * the first one still live; others, every one (see inExpiryOrder).
   */
  private sweepExpiredEntriesWhenDue(now: number): void {
    const clockMovedBackwards: boolean = now < this.lastSweepAt;

    if (
      !clockMovedBackwards &&
      now - this.lastSweepAt < EXPIRED_ENTRY_SWEEP_INTERVAL_MS
    ) {
      return;
    }

    this.lastSweepAt = now;

    if (this.store.size === 0) {
      this.earliestExpiresAt = Number.POSITIVE_INFINITY;
      return;
    }

    if (!clockMovedBackwards && now <= this.earliestExpiresAt) {
      return;
    }

    let nextEarliest: number = Number.POSITIVE_INFINITY;
    let expiredCount: number = 0;
    // For a sweep that reads every entry: whether those it keeps are in order.
    let keptInOrder: boolean = true;
    let lastKeptExpiresAt: number = Number.NEGATIVE_INFINITY;

    // Deleting the entry being visited is safe while iterating a Map.
    for (const [key, entry] of this.store) {
      if (now > entry.expiresAt) {
        this.removeEntry(key);
        expiredCount++;
        continue;
      }

      if (this.inExpiryOrder) {
        // The first entry still live: every one after it expires no earlier.
        nextEarliest = entry.expiresAt;
        break;
      }

      if (entry.expiresAt < nextEarliest) {
        nextEarliest = entry.expiresAt;
      }

      if (entry.expiresAt < lastKeptExpiresAt) {
        keptInOrder = false;
      }

      lastKeptExpiresAt = entry.expiresAt;
    }

    if (!this.inExpiryOrder && keptInOrder) {
      // What is left expires in the order it is held: the next sweep stops early.
      this.inExpiryOrder = true;
      this.lastWrittenExpiresAt = lastKeptExpiresAt;
    }

    if (expiredCount > 0) {
      InMemoryTTLCache.recordEviction("ttl", expiredCount);
    }

    this.earliestExpiresAt = nextEarliest;
  }

  private static recordRequest(outcome: "hit" | "miss"): void {
    try {
      if (
        typeof Telemetry.isMetricsEnabled === "function" &&
        Telemetry.isMetricsEnabled() &&
        typeof AppMetrics.getCacheRequestCounter === "function"
      ) {
        AppMetrics.getCacheRequestCounter().add(1, {
          "cache.tier": "memory_ttl",
          outcome,
        });
      }
    } catch {
      // Metrics must never disrupt cache operations.
    }
  }

  private static recordEviction(
    reason: "capacity" | "ttl",
    count: number,
  ): void {
    try {
      if (
        typeof Telemetry.isMetricsEnabled === "function" &&
        Telemetry.isMetricsEnabled() &&
        typeof AppMetrics.getCacheEvictionCounter === "function"
      ) {
        AppMetrics.getCacheEvictionCounter().add(count, {
          "cache.tier": "memory_ttl",
          reason,
        });
      }
    } catch {
      // Metrics must never disrupt cache operations.
    }
  }

  // Deletes an entry other than by eviction, letting the cursor go.
  private removeEntry(key: string): void {
    if (this.store.delete(key)) {
      this.forgetOldest();
    }
  }

  /*
   * Lets go of the iterator that finds the oldest entry (see oldestKeys);
   * the next eviction starts a new one at the store's first entry.
   */
  private forgetOldest(): void {
    this.oldestKeys.reset();
  }
}
