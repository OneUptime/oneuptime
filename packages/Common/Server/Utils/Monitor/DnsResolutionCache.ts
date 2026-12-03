import dns from "dns";
import OldestKeyMap from "../../../Utils/OldestKeyMap";
import { getThreadpoolSize } from "../LibuvThreadpool";

// libuv's threadpool, as this process runs it (LibuvThreadpool).
export { getThreadpoolSize };

/*
 * Small positive/negative DNS cache for correlating datagram source IPs
 * (SNMP traps, syslog) to NetworkDevices registered by DNS name instead of
 * IP address. Every trap from such a device used to be silently dropped —
 * the ingest paths match hostname == source IP by exact string — so this
 * cache lets them resolve the handful of DNS-named devices per probe
 * without hammering the resolver on every datagram.
 *
 * Failures are cached too (as an empty address list) so an unresolvable
 * hostname does not retry on every trap. The resolver and clock are
 * injectable for tests.
 *
 * lookup() also says whether the name was resolved at all: a name that has
 * no address (ENOTFOUND, ENODATA) is resolved to none, while a lookup that
 * timed out or that the resolver could not answer is not resolved. A
 * caller that must not take "no answer" for "no address" - the blocklist,
 * which never blocks an address it cannot tell is the project's own - reads
 * that, and may keep failures for less time (failureTtlInMs).
 *
 * WHAT A LOOKUP COSTS THE REST OF THE SERVER (OneUptime issue #11558).
 * dns.lookup is the system's own resolver (getaddrinfo: the hosts file,
 * the search domains, nsswitch), and it runs on libuv's threadpool - four
 * threads unless UV_THREADPOOL_SIZE says otherwise, shared with every file
 * read, zlib stream, crypto call and the server's own connections' lookups.
 * Each lookup holds one thread, blocked, until the resolver answers, and a
 * lookup that timed out here holds it still: getaddrinfo cannot be called
 * off. So:
 *
 *   - Lookups of one name at once share one lookup.
 *   - A cache may let at most `maxLookupsAtOnce` lookups run at once (trap
 *     matching's lets half the threadpool, at most two:
 *     MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE);
 *     the rest wait their turn. A lookup holds its turn until the resolver
 *     itself returns, past its timeout too, so a resolver that never
 *     answers holds that many threads and no more - for at most
 *     MAX_DNS_LOOKUP_HOLD_MS each.
 *   - A lookup's time counts from when it starts, never while it waits its
 *     turn: no lookup is taken for failed only because it waited.
 *   - An answer past its TTL may still answer, for `staleTtlInMs` more,
 *     while the name is looked up again in the background: a name in use
 *     is resolved ahead of the datagrams that need it, which never wait for
 *     it again. A lookup that refreshes it and gets no answer keeps the
 *     answer it had, and is not tried again for failureTtlInMs.
 */

interface DnsCacheEntry {
  addresses: Array<string>;
  isResolved: boolean;
  // Until when it answers as it is.
  expiresAt: number;
  /*
   * An answer past expiresAt still answers until this, while the name is
   * looked up again (staleTtlInMs). A failure's is its expiresAt.
   */
  usableUntil: number;
  // A lookup that refreshed it got no answer: none is started before this.
  retryAfter?: number | undefined;
}

export interface DnsResolution {
  addresses: Array<string>;
  // False when the lookup failed, rather than found the name has no address.
  isResolved: boolean;
}

// The resolver's answers for a name that exists nowhere, or has no address.
const NO_ADDRESS_CODES: ReadonlyArray<string> = ["ENOTFOUND", "ENODATA"];

function isNoAddressError(error: unknown): boolean {
  const code: unknown =
    error && typeof error === "object"
      ? (error as { code?: unknown }).code
      : undefined;

  return typeof code === "string" && NO_ADDRESS_CODES.includes(code);
}

export type ResolveHostnameFunction = (
  hostname: string,
) => Promise<Array<string>>;

export type NowFunction = () => number;

/*
 * dns.lookup has no timeout of its own, so a wedged resolver would
 * otherwise stall the trap/syslog ingest path. A lookup is answered as
 * failed this long after it starts; the failure is then negative-cached
 * like any other resolution error.
 */
export const DEFAULT_DNS_LOOKUP_TIMEOUT_MS: number = 2000;

/*
 * The longest a lookup that timed out holds its turn while the system's
 * lookup is still under way: glibc asks each of up to three nameservers
 * for five seconds, twice. Past it the turn is given up, so a resolver
 * that never returns cannot hold the cache's turns for ever.
 */
export const MAX_DNS_LOOKUP_HOLD_MS: number = 30 * 1000;

/*
 * How many system lookups a cache that guards the threadpool lets run at
 * once: half the pool, at least one - two of the default four, so the
 * server's file, crypto and own lookups always have threads left. And at
 * most two, on the bigger pool an App process sizes for its CPUs
 * (LibuvThreadpool, #12172): the names are a probe's handful, each kept
 * five minutes, and the Network Devices page says two at a time.
 */
export const MAX_SYSTEM_DNS_LOOKUPS_AT_ONCE: number = Math.max(
  1,
  Math.min(2, Math.floor(getThreadpoolSize() / 2)),
);

const systemResolver: ResolveHostnameFunction = async (
  hostname: string,
): Promise<Array<string>> => {
  const results: Array<dns.LookupAddress> = await dns.promises.lookup(
    hostname,
    {
      all: true,
      verbatim: true,
    },
  );

  return results.map((result: dns.LookupAddress) => {
    return result.address;
  });
};

/*
 * Turns to run a lookup, at most `size` at once; the rest wait, first come
 * first served. A turn is handed back once: a second release does nothing.
 */
export class DnsLookupTurns {
  private inUse: number = 0;
  private readonly waiting: Array<() => void> = [];

  public constructor(private readonly size: number) {}

  public take(): Promise<() => void> {
    return new Promise<() => void>(
      (resolve: (release: () => void) => void): void => {
        const grant: () => void = (): void => {
          this.inUse++;

          let isReleased: boolean = false;

          resolve((): void => {
            if (isReleased) {
              return;
            }

            isReleased = true;
            this.inUse--;

            const next: (() => void) | undefined = this.waiting.shift();

            if (next) {
              next();
            }
          });
        };

        if (this.inUse < this.size) {
          grant();
          return;
        }

        this.waiting.push(grant);
      },
    );
  }

  // How many lookups run now, and how many wait their turn.
  public getInUse(): number {
    return this.inUse;
  }

  public getWaiting(): number {
    return this.waiting.length;
  }
}

export class DnsResolutionCache {
  private cache: OldestKeyMap<string, DnsCacheEntry> = new OldestKeyMap<
    string,
    DnsCacheEntry
  >();

  // The lookups under way, by name, so callers at once share one.
  private lookupsUnderWay: Map<string, Promise<DnsResolution>> = new Map();

  private ttlInMs: number;
  private failureTtlInMs: number;
  private staleTtlInMs: number;
  private maxEntries: number;
  private timeoutInMs: number;
  private resolver: ResolveHostnameFunction;
  private now: NowFunction;
  private turns: DnsLookupTurns | null;

  public constructor(options?: {
    ttlInMs?: number | undefined;
    // How long a lookup that failed is kept: ttlInMs unless said.
    failureTtlInMs?: number | undefined;
    /*
     * How long an answer past its TTL still answers while the name is
     * looked up again in the background. None unless said: past its TTL,
     * an answer is looked up again before it answers.
     */
    staleTtlInMs?: number | undefined;
    maxEntries?: number | undefined;
    // How long a lookup may take once it starts.
    timeoutInMs?: number | undefined;
    // At most this many lookups at once; any number unless said.
    maxLookupsAtOnce?: number | undefined;
    resolver?: ResolveHostnameFunction | undefined;
    now?: NowFunction | undefined;
  }) {
    this.ttlInMs = options?.ttlInMs ?? 5 * 60 * 1000;
    this.failureTtlInMs = options?.failureTtlInMs ?? this.ttlInMs;
    this.staleTtlInMs = Math.max(0, options?.staleTtlInMs ?? 0);
    this.maxEntries = options?.maxEntries ?? 5000;
    this.timeoutInMs = options?.timeoutInMs ?? DEFAULT_DNS_LOOKUP_TIMEOUT_MS;
    this.resolver = options?.resolver ?? systemResolver;
    this.now = options?.now ?? Date.now;
    this.turns =
      options?.maxLookupsAtOnce !== undefined
        ? new DnsLookupTurns(Math.max(1, Math.floor(options.maxLookupsAtOnce)))
        : null;
  }

  /*
   * Addresses for a hostname, from cache when fresh. Resolution errors
   * return (and cache) an empty list — callers treat that as "no match",
   * never as an exception.
   */
  public async resolve(hostname: string): Promise<Array<string>> {
    return (await this.lookup(hostname)).addresses;
  }

  /*
   * A hostname's addresses, from cache when fresh, and whether it was
   * resolved: false when the lookup failed - timed out, or the resolver
   * could not answer - rather than found the name has no address. Never
   * throws.
   */
  public async lookup(hostname: string): Promise<DnsResolution> {
    const key: string = hostname.toLowerCase();
    const nowInMs: number = this.now();

    const cached: DnsCacheEntry | undefined = this.cache.get(key);

    if (cached && cached.expiresAt > nowInMs) {
      return { addresses: cached.addresses, isResolved: cached.isResolved };
    }

    if (cached && cached.isResolved && cached.usableUntil > nowInMs) {
      // Past its TTL: it answers now, and the name is looked up again behind it.
      if (cached.retryAfter === undefined || cached.retryAfter <= nowInMs) {
        this.lookUpOnce(hostname, key).catch((): void => {
          // A lookup answers its failures; it never rejects.
        });
      }

      return { addresses: cached.addresses, isResolved: true };
    }

    return this.lookUpOnce(hostname, key);
  }

  // How many lookups run now, and wait their turn: none unless bounded.
  public getLookupsInFlight(): { running: number; waiting: number } {
    return {
      running: this.turns?.getInUse() ?? this.lookupsUnderWay.size,
      waiting: this.turns?.getWaiting() ?? 0,
    };
  }

  public clear(): void {
    this.cache.clear();
  }

  // The lookup of a name under way, or a new one. Never rejects.
  private lookUpOnce(hostname: string, key: string): Promise<DnsResolution> {
    const underWay: Promise<DnsResolution> | undefined =
      this.lookupsUnderWay.get(key);

    if (underWay) {
      return underWay;
    }

    const lookup: Promise<DnsResolution> = this.lookUp(hostname, key);

    this.lookupsUnderWay.set(key, lookup);

    return lookup;
  }

  private async lookUp(hostname: string, key: string): Promise<DnsResolution> {
    try {
      const release: (() => void) | null = this.turns
        ? await this.turns.take()
        : null;

      const resolution: DnsResolution = await this.askResolver(
        hostname,
        release,
      );

      // Kept before the callers waiting on it read it.
      this.keep(key, resolution);

      return resolution;
    } finally {
      this.lookupsUnderWay.delete(key);
    }
  }

  /*
   * One lookup, answered within timeoutInMs of starting. Its turn is given
   * back when the resolver itself returns - a lookup that timed out still
   * holds its thread - or after MAX_DNS_LOOKUP_HOLD_MS.
   */
  private askResolver(
    hostname: string,
    release: (() => void) | null,
  ): Promise<DnsResolution> {
    return new Promise<DnsResolution>(
      (resolve: (resolution: DnsResolution) => void): void => {
        let isAnswered: boolean = false;
        let holdTimer: ReturnType<typeof setTimeout> | undefined = undefined;

        const giveTurnBack: () => void = (): void => {
          if (holdTimer !== undefined) {
            clearTimeout(holdTimer);
          }

          release?.();
        };

        const answer: (resolution: DnsResolution) => void = (
          resolution: DnsResolution,
        ): void => {
          if (isAnswered) {
            return;
          }

          isAnswered = true;
          clearTimeout(timeout);
          resolve(resolution);
        };

        const timeout: ReturnType<typeof setTimeout> = setTimeout(
          (): void => {
            answer({ addresses: [], isResolved: false });
          },
          Math.max(0, this.timeoutInMs),
        );

        // Never keep the process alive just for this timer.
        timeout.unref?.();

        if (release) {
          holdTimer = setTimeout(giveTurnBack, MAX_DNS_LOOKUP_HOLD_MS);
          holdTimer.unref?.();
        }

        let pending: Promise<Array<string>>;

        try {
          pending = Promise.resolve(this.resolver(hostname));
        } catch (error) {
          pending = Promise.reject(error);
        }

        pending.then(
          (addresses: Array<string>): void => {
            giveTurnBack();
            answer({
              addresses: Array.isArray(addresses) ? addresses : [],
              isResolved: true,
            });
          },
          (error: unknown): void => {
            giveTurnBack();
            // Negative-cache resolution failures.
            answer({ addresses: [], isResolved: isNoAddressError(error) });
          },
        );
      },
    );
  }

  private keep(key: string, resolution: DnsResolution): void {
    const nowInMs: number = this.now();
    const kept: DnsCacheEntry | undefined = this.cache.get(key);

    if (
      !resolution.isResolved &&
      kept &&
      kept.isResolved &&
      kept.usableUntil > nowInMs
    ) {
      /*
       * No answer this time: the answer it had answers until its time is
       * up, and the name is not looked up again for failureTtlInMs.
       */
      kept.retryAfter = nowInMs + this.failureTtlInMs;
      return;
    }

    if (this.cache.size >= this.maxEntries && !this.cache.has(key)) {
      // Bound memory: evict the oldest entry (Map preserves insert order).
      const oldestKey: string | undefined = this.cache.oldestKey();
      if (oldestKey !== undefined) {
        this.cache.delete(oldestKey);
      }
    }

    const expiresAt: number =
      nowInMs + (resolution.isResolved ? this.ttlInMs : this.failureTtlInMs);

    this.cache.set(key, {
      addresses: resolution.addresses,
      isResolved: resolution.isResolved,
      expiresAt: expiresAt,
      usableUntil: resolution.isResolved
        ? expiresAt + this.staleTtlInMs
        : expiresAt,
    });
  }
}

export default DnsResolutionCache;
