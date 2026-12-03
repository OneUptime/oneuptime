/*
 * A SET OF PROJECTS, READ WITH ONE QUERY FOR EVERY PROJECT.
 *
 * Ingest asks of each batch's project whether it has something - team or
 * label budgets, usage metrics published (TelemetryIngestAttribution-
 * Settings), pipelines, drop filters, scrub rules (the telemetry loaders,
 * #12281) - that most projects never set up. Asking each project on its
 * own is a query per project per server a minute, nearly all finding
 * nothing; this reads, once a minute per server, every project that has
 * one, and a project not in it costs a lookup.
 *
 * What was read last is used while the next read runs, so a batch waits
 * only for the first read - once for all the batches that ask meanwhile.
 * A set that is more than maxStaleMs past its time is no longer used while
 * it is read again: the batch waits, so what a batch is told is never
 * older than that. A read that fails keeps what was read last, and is
 * tried again a few seconds later; while nothing was ever read, the set is
 * not known (getIfRead answers null), which a caller that must not take
 * "not known" for "none" asks.
 *
 * forget() makes the next get wait for a read, and a read already in
 * flight store nothing: what changed on this server is seen at once.
 */

export const PROJECT_SET_TTL_MS: number = 60 * 1000;
export const PROJECT_SET_FAILED_READ_TTL_MS: number = 10 * 1000;

// A read in flight: it stores what it read only while it is still the one.
interface Load {
  promise: Promise<Set<string> | null>;
}

export default class ProjectSet {
  // What is used, and until when; a null value: never read, the read failed.
  private cached: { value: Set<string> | null; expiresAt: number } | null =
    null;
  // What was read last, kept through forget(): a failed read falls back on it.
  private lastRead: Set<string> | null = null;
  private load: Load | null = null;

  public constructor(
    private readonly what: string,
    private readonly read: () => Promise<Set<string>>,
    private readonly logFailedRead: (what: string, err: unknown) => void,
    private readonly ttlMs: number = PROJECT_SET_TTL_MS,
    private readonly failedReadTtlMs: number = PROJECT_SET_FAILED_READ_TTL_MS,
    // How long past its time a set is still used while it is read again.
    private readonly maxStaleMs: number = Number.POSITIVE_INFINITY,
  ) {}

  // Every project in the set: none while it was never read.
  public async get(): Promise<Set<string>> {
    return (await this.getIfRead()) || new Set<string>();
  }

  // Every project in the set, or null while it was never read.
  public getIfRead(): Promise<Set<string> | null> {
    if (this.cached) {
      const pastItsTime: number = Date.now() - this.cached.expiresAt;

      if (pastItsTime >= 0) {
        if (pastItsTime > this.maxStaleMs) {
          return (this.load || this.start()).promise;
        }

        if (!this.load) {
          void this.start().promise;
        }
      }

      return Promise.resolve(this.cached.value);
    }

    return (this.load || this.start()).promise;
  }

  // The next get() waits for a read, and a read in flight stores nothing.
  public forget(): void {
    this.cached = null;
    this.load = null;
  }

  // Forget everything: for tests.
  public clear(): void {
    this.forget();
    this.lastRead = null;
  }

  private start(): Load {
    const load: Load = {
      promise: Promise.resolve(null),
    };

    this.load = load;

    load.promise = (async (): Promise<Set<string> | null> => {
      let value: Set<string> | null;
      let isRead: boolean = true;

      try {
        value = await this.read();
      } catch (err) {
        value = this.lastRead;
        isRead = false;

        // A log that fails must not leave this read unsettled for good.
        try {
          this.logFailedRead(this.what, err);
        } catch {
          // Nothing more to do: the read is tried again in a few seconds.
        }
      }

      // Forgotten meanwhile: what this read found is not stored.
      if (this.load === load) {
        this.load = null;
        this.cached = {
          value: value,
          expiresAt: Date.now() + (isRead ? this.ttlMs : this.failedReadTtlMs),
        };

        if (isRead) {
          this.lastRead = value;
        }
      }

      return value;
    })();

    return load;
  }
}
