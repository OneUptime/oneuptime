import { PROBE_ID } from "../Config";
import LocalCache from "Common/Server/Infrastructure/LocalCache";
import Sleep from "Common/Types/Sleep";
import crypto from "crypto";

/*
 * Deterministic per-probe cron jitter (#11745).
 *
 * All probes running the same cron schedule (EVERY_TEN_SECONDS, EVERY_MINUTE,
 * EVERY_THIRTY_SECONDS, EVERY_FIVE_MINUTE) used to fire synchronized at :00,
 * creating synchronized thundering-herd spikes against App ingress and Postgres
 * (up to ~40k req/s across 5,000 probes). Hashing (probeId, jobName) spreads
 * every probe's cron ticks uniformly across its interval, consistently across
 * ticks and restarts.
 */
export const PROBE_CRON_JITTER_10S_MAX_MS: number = 9000;
export const PROBE_CRON_JITTER_30S_MAX_MS: number = 25000;
export const PROBE_CRON_JITTER_1M_MAX_MS: number = 45000;
export const PROBE_CRON_JITTER_5M_MAX_MS: number = 240000;

const PROCESS_FALLBACK_SEED: string = crypto.randomBytes(8).toString("hex");

export default class ProbeCronJitter {
  private static enabled: boolean = true;

  public static setEnabledForTests(enabled: boolean): void {
    ProbeCronJitter.enabled = enabled;
  }

  public static resolveProbeSeed(probeIdOverride?: string | undefined): string {
    if (probeIdOverride) {
      return probeIdOverride;
    }

    const cachedId: string | undefined = LocalCache.getString(
      "PROBE",
      "PROBE_ID",
    );

    if (cachedId) {
      return cachedId;
    }

    if (PROBE_ID) {
      return PROBE_ID.toString();
    }

    return PROCESS_FALLBACK_SEED;
  }

  /*
   * Returns a deterministic integer offset in [0, maxJitterMs) derived from
   * SHA-256(probeSeed + ":" + jobName).
   */
  public static getOffsetMs(
    jobName: string,
    maxJitterMs: number,
    probeIdOverride?: string | undefined,
  ): number {
    const cap: number = Math.floor(maxJitterMs);

    if (cap <= 1) {
      return 0;
    }

    const seed: string = ProbeCronJitter.resolveProbeSeed(probeIdOverride);
    const digest: Buffer = crypto
      .createHash("sha256")
      .update(`${seed}:${jobName}`, "utf8")
      .digest();

    return digest.readUInt32BE(0) % cap;
  }

  /*
   * Sleeps for this probe+job's deterministic jitter offset. Returns the
   * slept duration in milliseconds (0 when disabled in tests or cap <= 1).
   */
  public static async sleepForJob(
    jobName: string,
    maxJitterMs: number,
    probeIdOverride?: string | undefined,
  ): Promise<number> {
    if (!ProbeCronJitter.enabled) {
      return 0;
    }

    const delayMs: number = ProbeCronJitter.getOffsetMs(
      jobName,
      maxJitterMs,
      probeIdOverride,
    );

    if (delayMs > 0) {
      await Sleep.sleep(delayMs);
    }

    return delayMs;
  }
}
