import GlobalCache, {
  CacheStringEntry,
} from "../../Infrastructure/GlobalCache";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import logger from "../Logger";
import { createHash } from "crypto";

/*
 * Which URL secret keys belong to real Incoming Request monitors, kept in
 * Redis as hashed presence markers ("1") with a one-day TTL.
 *
 * Why this exists beside MonitorSecretKeyCache and
 * IncomingRequestReceivedAtStore:
 *
 *   - MonitorSecretKeyCache holds the monitor and project ID for 60 seconds
 *     (the bound for active-subscription and pause-state freshness).
 *   - IncomingRequestReceivedAtStore holds the last arrival timestamp for
 *     heartbeat liveness, so only accepted requests and monitors with an
 *     Incoming Request time-window criteria ever create an entry there.
 *
 * The ingest edge (IncomingRequestSecretGate.findMonitorAtEdge) refuses to
 * query Postgres for an unauthenticated request whose key is neither cached
 * nor registered, so a flood of made-up UUIDs costs no database reads. Using
 * IncomingRequestReceivedAtStore alone as that gate meant a brand-new monitor
 * (whose first request had not been accepted yet), a rotated key, a paused
 * monitor, or a webhook monitor without a heartbeat time-window criteria
 * missed the edge check and answered 200 even when the project required an
 * incoming request secret — before the worker silently dropped the request.
 *
 * Separating known-key presence from arrival timestamps fixes that without
 * faking a heartbeat receipt or extending the 60-second monitor cache:
 *
 *   - MonitorService remembers a key on monitor create and key rotation, and
 *     forgets old/deleted keys;
 *   - ProcessIncomingRequestIngest remembers any real key it resolves from
 *     Postgres (even if the request is refused or the monitor is paused), and
 *     forgets keys whose monitor no longer exists;
 *   - CheckHeartbeat refreshes all enabled Incoming Request monitors' keys in
 *     one pipelined Redis batch per sweep page;
 *   - IncomingRequestSecretGate checks isKnown() before querying Postgres,
 *     forgets a stale marker if the monitor is gone, and refreshes on hit.
 *
 * Secret keys are hashed with SHA-256 after trimming and lower-casing (as
 * Postgres matches UUIDs case-insensitively), so a key never appears in Redis.
 * Every call is best effort and never throws.
 */
export default class IncomingRequestKnownKeyStore {
  public static readonly NAMESPACE: string = "incoming-request-known-key";

  /*
   * One day: refreshed on create, rotation, edge/worker lookup and every
   * 30-second heartbeat sweep, while still letting keys of deleted monitors
   * age out if a forget ever misses (#12180).
   */
  public static readonly EXPIRES_IN_SECONDS: number =
    OneUptimeDate.getSecondsInDays(1);

  public static async isKnown(
    secretKey: string | ObjectID | null | undefined,
  ): Promise<boolean> {
    const key: string | null = this.getKey(secretKey);

    if (!key) {
      return false;
    }

    try {
      return (await GlobalCache.getString(this.NAMESPACE, key)) !== null;
    } catch (err) {
      logger.debug(
        "Could not read whether an incoming request monitor's key is known.",
      );
      logger.debug(err);
      return false;
    }
  }

  public static async remember(
    secretKey: string | ObjectID | null | undefined,
  ): Promise<void> {
    const key: string | null = this.getKey(secretKey);

    if (!key) {
      return;
    }

    try {
      await GlobalCache.setString(this.NAMESPACE, key, "1", {
        expiresInSeconds: this.EXPIRES_IN_SECONDS,
      });
    } catch (err) {
      logger.debug(
        "Could not remember an incoming request monitor's key in the cache.",
      );
      logger.debug(err);
    }
  }

  /*
   * Pipelined batch version of `remember` for sweep pages: registers every
   * valid key on the page in a single Redis pipeline round trip.
   */
  public static async rememberBatch(
    secretKeys: ReadonlyArray<string | ObjectID | null | undefined>,
  ): Promise<void> {
    const seen: Set<string> = new Set<string>();
    const entries: Array<CacheStringEntry> = [];

    for (const secretKey of secretKeys) {
      const key: string | null = this.getKey(secretKey);

      if (!key || seen.has(key)) {
        continue;
      }

      seen.add(key);
      entries.push({ key, value: "1" });
    }

    if (entries.length === 0) {
      return;
    }

    try {
      await GlobalCache.setStrings(this.NAMESPACE, entries, {
        expiresInSeconds: this.EXPIRES_IN_SECONDS,
      });
    } catch (err) {
      logger.debug(
        "Could not batch-remember incoming request monitor keys in the cache.",
      );
      logger.debug(err);
    }
  }

  public static async forget(
    secretKey: string | ObjectID | null | undefined,
  ): Promise<void> {
    const key: string | null = this.getKey(secretKey);

    if (!key) {
      return;
    }

    try {
      await GlobalCache.deleteKey(this.NAMESPACE, key);
    } catch (err) {
      logger.debug(
        "Could not forget an incoming request monitor's key in the cache.",
      );
      logger.debug(err);
    }
  }

  /*
   * The secret key travels in the URL, so hash it rather than spell it out in
   * Redis key names. Lower-cased first: Postgres matches the uuid column
   * case-insensitively.
   */
  public static getKey(
    secretKey: string | ObjectID | null | undefined,
  ): string | null {
    const normalized: string = (secretKey?.toString() || "")
      .trim()
      .toLowerCase();

    if (!normalized) {
      return null;
    }

    return createHash("sha256").update(normalized).digest("hex");
  }
}
