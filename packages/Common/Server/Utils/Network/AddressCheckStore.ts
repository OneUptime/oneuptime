import GlobalCache from "../../Infrastructure/GlobalCache";
import Redis from "../../Infrastructure/Redis";
import logger from "../Logger";
import { NetworkCheckCache } from "./NetworkCheckStore";
import AddressCheckUtil, {
  ADDRESS_CHECK_KEEP_FOR_MS,
  AddressCheckResult,
} from "../../../Types/InstallationHealth/AddressCheck";

/*
 * WHAT THE LAST ADDRESS CHECK FOUND, KEPT FOR A DAY (#12976).
 *
 * The check runs when someone asks - `npm run doctor`, diagnose.sh, Admin >
 * Health > Network & domains - never on its own: what it found is kept in
 * Valkey for ADDRESS_CHECK_KEEP_FOR_MS, so every App server's page shows
 * the same answer and OneUptime Health's live updates finding names the
 * proxy it found, and in this process too, for when Valkey cannot be
 * reached. Two requests for a check at once on one App server share the
 * one run: it sends 55 MB through the proxy.
 *
 * read() never runs a check.
 */

export const ADDRESS_CHECK_CACHE_NAMESPACE: string = "address-check";
export const ADDRESS_CHECK_CACHE_KEY: string = "last";

const valkeyCache: () => NetworkCheckCache | null =
  (): NetworkCheckCache | null => {
    if (!Redis.isConnected()) {
      return null;
    }

    return {
      get: (): Promise<string | null> => {
        return GlobalCache.getString(
          ADDRESS_CHECK_CACHE_NAMESPACE,
          ADDRESS_CHECK_CACHE_KEY,
        );
      },
      set: (value: string, expiresInSeconds: number): Promise<void> => {
        return GlobalCache.setString(
          ADDRESS_CHECK_CACHE_NAMESPACE,
          ADDRESS_CHECK_CACHE_KEY,
          value,
          { expiresInSeconds: expiresInSeconds },
        );
      },
    };
  };

export class AddressCheckStore {
  private kept: AddressCheckResult | null = null;
  private running: Promise<AddressCheckResult> | null = null;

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
  public async read(): Promise<AddressCheckResult | null> {
    const at: Date = new Date(this.now());
    const cache: NetworkCheckCache | null = this.cache();

    if (cache) {
      try {
        const stored: string | null = await cache.get();
        const result: AddressCheckResult | null = stored
          ? AddressCheckUtil.parse(JSON.parse(stored))
          : null;

        if (result && AddressCheckUtil.isFresh(result, at)) {
          return result;
        }
      } catch (err) {
        logger.debug("Could not read the last address check from Valkey.");
        logger.debug(err);
      }
    }

    return this.kept && AddressCheckUtil.isFresh(this.kept, at)
      ? this.kept
      : null;
  }

  // Keeps what a check found. Never throws.
  public async save(result: AddressCheckResult): Promise<void> {
    this.kept = result;

    const cache: NetworkCheckCache | null = this.cache();

    if (!cache) {
      return;
    }

    try {
      await cache.set(
        JSON.stringify(result),
        Math.round(ADDRESS_CHECK_KEEP_FOR_MS / 1000),
      );
    } catch (err) {
      logger.debug("Could not keep the address check in Valkey.");
      logger.debug(err);
    }
  }

  /*
   * Runs `check` and keeps what it found; a run already under way on this
   * App server is joined, not started again.
   */
  public async run(
    check: () => Promise<AddressCheckResult>,
  ): Promise<AddressCheckResult> {
    if (!this.running) {
      this.running = (async (): Promise<AddressCheckResult> => {
        try {
          const result: AddressCheckResult = await check();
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

export default new AddressCheckStore();
