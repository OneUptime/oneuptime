import GlobalCache from "../../Infrastructure/GlobalCache";
import Redis from "../../Infrastructure/Redis";
import logger from "../Logger";
import NetworkCheckUtil, {
  NETWORK_CHECK_KEEP_FOR_MS,
  NetworkCheckResult,
} from "../../../Types/InstallationHealth/NetworkCheck";

/*
 * WHAT THE LAST NETWORK CHECK FOUND, KEPT FOR A DAY (#12778).
 *
 * The check runs when an admin asks (run), never on its own: what it found
 * is kept in Valkey for NETWORK_CHECK_KEEP_FOR_MS - so every App server's
 * Health page and doctor read the same answer - and in this process too,
 * for when Valkey cannot be reached. Two requests for a check at once on
 * one App server share the one run.
 *
 * read() never runs a check: loading the Health page, the doctor and the
 * support bundle only read what the last one found.
 */

export const NETWORK_CHECK_CACHE_NAMESPACE: string = "network-check";
export const NETWORK_CHECK_CACHE_KEY: string = "last";

// Where the answer is kept beside this process: Valkey, or a test's.
export interface NetworkCheckCache {
  get(): Promise<string | null>;
  set(value: string, expiresInSeconds: number): Promise<void>;
}

const valkeyCache: () => NetworkCheckCache | null =
  (): NetworkCheckCache | null => {
    if (!Redis.isConnected()) {
      return null;
    }

    return {
      get: (): Promise<string | null> => {
        return GlobalCache.getString(
          NETWORK_CHECK_CACHE_NAMESPACE,
          NETWORK_CHECK_CACHE_KEY,
        );
      },
      set: (value: string, expiresInSeconds: number): Promise<void> => {
        return GlobalCache.setString(
          NETWORK_CHECK_CACHE_NAMESPACE,
          NETWORK_CHECK_CACHE_KEY,
          value,
          { expiresInSeconds: expiresInSeconds },
        );
      },
    };
  };

export class NetworkCheckStore {
  private kept: NetworkCheckResult | null = null;
  private running: Promise<NetworkCheckResult> | null = null;

  public constructor(
    private readonly cache: () => NetworkCheckCache | null = valkeyCache,
    private readonly now: () => number = (): number => {
      return Date.now();
    },
  ) {}

  /*
   * What the last check found, while it is fresh: Valkey's answer, else
   * this process's own; null when there is none.
   */
  public async read(): Promise<NetworkCheckResult | null> {
    const at: Date = new Date(this.now());
    const cache: NetworkCheckCache | null = this.cache();

    if (cache) {
      try {
        const stored: string | null = await cache.get();
        const result: NetworkCheckResult | null = stored
          ? NetworkCheckUtil.parse(JSON.parse(stored))
          : null;

        if (result && NetworkCheckUtil.isFresh(result, at)) {
          return result;
        }
      } catch (err) {
        logger.debug("Could not read the last Network check from Valkey.");
        logger.debug(err);
      }
    }

    return this.kept && NetworkCheckUtil.isFresh(this.kept, at)
      ? this.kept
      : null;
  }

  // Keeps what a check found. Never throws.
  public async save(result: NetworkCheckResult): Promise<void> {
    this.kept = result;

    const cache: NetworkCheckCache | null = this.cache();

    if (!cache) {
      return;
    }

    try {
      await cache.set(
        JSON.stringify(result),
        Math.round(NETWORK_CHECK_KEEP_FOR_MS / 1000),
      );
    } catch (err) {
      logger.debug("Could not keep the Network check in Valkey.");
      logger.debug(err);
    }
  }

  /*
   * Runs `check` and keeps what it found; a run already under way on this
   * App server is joined, not started again.
   */
  public async run(
    check: () => Promise<NetworkCheckResult>,
  ): Promise<NetworkCheckResult> {
    if (!this.running) {
      this.running = (async (): Promise<NetworkCheckResult> => {
        try {
          const result: NetworkCheckResult = await check();
          await this.save(result);
          return result;
        } finally {
          this.running = null;
        }
      })();
    }

    return await this.running;
  }
}

export default new NetworkCheckStore();
