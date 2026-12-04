import crypto from "crypto";
import GlobalCache from "../../Infrastructure/GlobalCache";
import logger from "../Logger";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import VersionUtil from "../../../Utils/VersionUtil";
import ProbeKeyRefusalUtil, {
  PROBE_KEY_REFUSAL_TTL_SECONDS,
  PROBE_KEY_RESET_TTL_SECONDS,
  ProbeKeyRefusal,
  ProbeKeyRefusalReason,
} from "../../../Types/Probe/ProbeKeyRefusal";

/*
 * WRITING DOWN THAT A PROBE WAS REFUSED FOR A WRONG KEY (#12958).
 *
 * A request that names a probe with a key that is not its key is refused
 * (ProbeAuthorization), and its page now says so: the last refusal of each
 * probe is kept in Valkey for 24 hours (probe-refusal:<probeId>) - when,
 * from which address, what release the probe said it runs, and whether the
 * key it sent is the one the probe had before its key was last reset. At
 * Reset Probe Key, the key the probe had is remembered for a week as its
 * SHA-256 digest (probe-key-reset:<probeId>), never as the key; a long
 * random key's digest says nothing of the key.
 *
 *   - Never for an id that never belonged to a probe: the caller says
 *     whether the probe exists (probeExists), and nothing is written when
 *     it does not.
 *   - Of the release the request said, only a release (VersionUtil): a
 *     request with a wrong key can come from anyone, and other words it
 *     sent are never put on the probe's page.
 *   - Best-effort and off the request's path: the request is answered
 *     without waiting, and nothing here throws.
 *   - Bounded: each replica writes a probe's refusal at most once every
 *     PROBE_KEY_REFUSAL_RECORD_EVERY_MS, and at most
 *     MAX_PROBE_KEY_REFUSALS_PER_WINDOW refusals of any probes in that
 *     time, so a client sending wrong keys, or names it made up, costs
 *     OneUptime no more than that. The wrong-key rate limit
 *     (WrongComponentKeyLimit) is apart from this, and its rules are as
 *     they were.
 */

export const PROBE_KEY_REFUSAL_CACHE_NAMESPACE: string = "probe-refusal";
export const PROBE_KEY_RESET_CACHE_NAMESPACE: string = "probe-key-reset";

// One replica writes a probe's refusal down at most this often.
export const PROBE_KEY_REFUSAL_RECORD_EVERY_MS: number = 10 * 1000;

// And at most this many refusals, of any probes, in that time.
export const MAX_PROBE_KEY_REFUSALS_PER_WINDOW: number = 50;

// How many probes' last writes one replica remembers.
const MAX_REMEMBERED_PROBES: number = 10000;

interface ProbeKeyReset {
  previousKeyHash: string;
  resetAt: string;
}

export default class ProbeKeyRefusals {
  private static lastRecordedAt: Map<string, number> = new Map();
  private static windowStartedAt: number = 0;
  private static recordedInWindow: number = 0;

  public static resetForTests(): void {
    ProbeKeyRefusals.lastRecordedAt.clear();
    ProbeKeyRefusals.windowStartedAt = 0;
    ProbeKeyRefusals.recordedInWindow = 0;
  }

  public static hashKey(key: string): string {
    return crypto.createHash("sha256").update(key).digest("hex");
  }

  /*
   * A probe's id as its entries are kept under: lower-cased, as Postgres
   * stores a uuid and ProbeReportIdentity spells it, so a page that names
   * the probe in another case finds what its requests wrote.
   */
  public static keyOf(probeId: ObjectID): string {
    return probeId.toString().trim().toLowerCase();
  }

  /*
   * At Reset Probe Key: the key the probe had, as its digest, and when it
   * was reset. Never throws.
   */
  public static async rememberKeyReset(data: {
    probeId: ObjectID;
    previousKey: string | null | undefined;
    resetAt?: Date | undefined;
  }): Promise<void> {
    if (!data.previousKey) {
      return;
    }

    try {
      const reset: ProbeKeyReset = {
        previousKeyHash: ProbeKeyRefusals.hashKey(data.previousKey),
        resetAt: (data.resetAt || OneUptimeDate.getCurrentDate()).toISOString(),
      };

      await GlobalCache.setString(
        PROBE_KEY_RESET_CACHE_NAMESPACE,
        ProbeKeyRefusals.keyOf(data.probeId),
        JSON.stringify(reset),
        { expiresInSeconds: PROBE_KEY_RESET_TTL_SECONDS },
      );
    } catch (err) {
      logger.debug(
        `Could not remember the key reset of probe ${data.probeId.toString()}: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  }

  /*
   * Writes down that a request named this probe with a key that is not its
   * key. True when it was written. Never throws; the request does not wait
   * for it.
   */
  public static async recordRefusal(data: {
    probeId: ObjectID;
    presentedKey: string;
    clientAddress: string | null | undefined;
    sentVersion: string | null | undefined;
    // Whether the probe exists: nothing is written for one that does not.
    probeExists: () => Promise<boolean>;
    now?: Date | undefined;
  }): Promise<boolean> {
    const now: Date = data.now || OneUptimeDate.getCurrentDate();
    const probeId: string = ProbeKeyRefusals.keyOf(data.probeId);

    try {
      if (!ProbeKeyRefusals.takeTurn(probeId, now.getTime())) {
        return false;
      }

      if (!(await data.probeExists())) {
        return false;
      }

      const reset: ProbeKeyReset | null =
        await ProbeKeyRefusals.readKeyReset(probeId);
      const isPreviousKey: boolean = Boolean(
        reset &&
          ProbeKeyRefusals.isSameDigest(
            reset.previousKeyHash,
            ProbeKeyRefusals.hashKey(data.presentedKey),
          ),
      );

      const refusal: ProbeKeyRefusal | null = ProbeKeyRefusalUtil.fromJSON({
        refusedAt: now.toISOString(),
        reason: isPreviousKey
          ? ProbeKeyRefusalReason.KeyReset
          : ProbeKeyRefusalReason.WrongKey,
        clientAddress: data.clientAddress || null,
        sentVersion: VersionUtil.canonicalize(data.sentVersion),
        keyResetAt: isPreviousKey ? reset!.resetAt : null,
      });

      if (!refusal) {
        return false;
      }

      await GlobalCache.setString(
        PROBE_KEY_REFUSAL_CACHE_NAMESPACE,
        probeId,
        JSON.stringify(ProbeKeyRefusalUtil.toJSON(refusal)),
        { expiresInSeconds: PROBE_KEY_REFUSAL_TTL_SECONDS },
      );

      return true;
    } catch (err) {
      logger.debug(
        `Could not write down the refusal of probe ${probeId}: ${err instanceof Error ? err.message : String(err)}`,
      );
      return false;
    }
  }

  // The probe's last refusal of the last 24 hours, or null. Never throws.
  public static async readRefusal(
    probeId: ObjectID,
  ): Promise<ProbeKeyRefusal | null> {
    try {
      const raw: string | null = await GlobalCache.getString(
        PROBE_KEY_REFUSAL_CACHE_NAMESPACE,
        ProbeKeyRefusals.keyOf(probeId),
      );

      return raw ? ProbeKeyRefusalUtil.fromJSON(JSON.parse(raw)) : null;
    } catch (err) {
      logger.debug(
        `Could not read the refusal of probe ${probeId.toString()}: ${err instanceof Error ? err.message : String(err)}`,
      );
      return null;
    }
  }

  private static async readKeyReset(
    probeId: string,
  ): Promise<ProbeKeyReset | null> {
    try {
      const raw: string | null = await GlobalCache.getString(
        PROBE_KEY_RESET_CACHE_NAMESPACE,
        probeId,
      );

      if (!raw) {
        return null;
      }

      const json: JSONObject = JSON.parse(raw) as JSONObject;

      if (
        typeof json["previousKeyHash"] !== "string" ||
        typeof json["resetAt"] !== "string"
      ) {
        return null;
      }

      return {
        previousKeyHash: json["previousKeyHash"],
        resetAt: json["resetAt"],
      };
    } catch {
      return null;
    }
  }

  private static isSameDigest(a: string, b: string): boolean {
    const aBytes: Buffer = Buffer.from(a, "utf8");
    const bBytes: Buffer = Buffer.from(b, "utf8");

    return (
      aBytes.length === bBytes.length && crypto.timingSafeEqual(aBytes, bBytes)
    );
  }

  /*
   * Whether this replica may write this probe's refusal now: not within
   * PROBE_KEY_REFUSAL_RECORD_EVERY_MS of its last, and not past the
   * window's budget.
   */
  private static takeTurn(probeId: string, nowMs: number): boolean {
    if (
      nowMs < ProbeKeyRefusals.windowStartedAt ||
      nowMs - ProbeKeyRefusals.windowStartedAt >=
        PROBE_KEY_REFUSAL_RECORD_EVERY_MS
    ) {
      ProbeKeyRefusals.windowStartedAt = nowMs;
      ProbeKeyRefusals.recordedInWindow = 0;
    }

    if (
      ProbeKeyRefusals.recordedInWindow >= MAX_PROBE_KEY_REFUSALS_PER_WINDOW
    ) {
      return false;
    }

    const last: number | undefined =
      ProbeKeyRefusals.lastRecordedAt.get(probeId);

    if (
      last !== undefined &&
      nowMs >= last &&
      nowMs - last < PROBE_KEY_REFUSAL_RECORD_EVERY_MS
    ) {
      return false;
    }

    if (
      ProbeKeyRefusals.lastRecordedAt.size >= MAX_REMEMBERED_PROBES &&
      !ProbeKeyRefusals.lastRecordedAt.has(probeId)
    ) {
      ProbeKeyRefusals.lastRecordedAt.clear();
    }

    ProbeKeyRefusals.lastRecordedAt.set(probeId, nowMs);
    ProbeKeyRefusals.recordedInWindow++;

    return true;
  }
}
