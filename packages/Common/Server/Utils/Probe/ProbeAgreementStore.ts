import Redis, { ClientType } from "../../Infrastructure/Redis";
import logger from "../Logger";
import ProbeDisagreementUtil, {
  PROBE_DISAGREEMENT_WINDOW_MINUTES,
  ProbeDisagreement,
} from "../../../Types/Probe/ProbeDisagreement";

/*
 * WHICH CHECKS A PROBE FAILED WHILE ANOTHER PROBE SAW THE MONITOR UP
 * (#12957, Types/Probe/ProbeDisagreement).
 *
 * For each result a probe sends of a monitor more than one probe checks -
 * once OneUptime has found the probe is the monitor's own - Valkey keeps:
 *
 *   - when each probe last saw the monitor up, in one small hash a
 *     monitor (probe-agreement-up:<monitor>);
 *   - for each probe and minute, its checks of monitors another probe saw
 *     up within the last ten minutes, how many of them it failed, and
 *     which monitors those were (probe-agreement:<probe>:<minute>).
 *
 * OneUptime Health and a custom probe's page read a probe's last ten
 * minutes. Every key lives for fifteen minutes past its last write, so the
 * store keeps itself to the window. A monitor checked by one probe writes
 * nothing.
 *
 * Best-effort: it never throws, and records in the background, off the
 * path of the result it counts. Without Valkey there is no disagreement.
 */

const NAMESPACE: string = "probe-agreement";
const KEY_TTL_IN_SECONDS: number = 15 * 60;
const MINUTE_IN_MS: number = 60 * 1000;
const WINDOW_IN_MS: number = PROBE_DISAGREEMENT_WINDOW_MINUTES * MINUTE_IN_MS;
const REDIS_OP_TIMEOUT_MS: number = 2000;
const CHECK_COUNT_FIELD: string = "c";
const FAILED_COUNT_FIELD: string = "f";
const FAILED_MONITOR_FIELD_PREFIX: string = "m:";

export interface ProbeCheckOutcome {
  probeId: string;
  monitorId: string;
  // Whether the probe reached the monitor and got an answer.
  isOnline: boolean;
  // The enabled probes of the monitor: under two there is nothing to compare.
  monitorProbeCount: number;
  now?: Date | undefined;
}

export default class ProbeAgreementStore {
  public static getUpKey(monitorId: string): string {
    return `${NAMESPACE}-up:${monitorId.toLowerCase()}`;
  }

  public static getMinuteKey(probeId: string, minute: number): string {
    return `${NAMESPACE}:${probeId.toLowerCase()}:${minute}`;
  }

  // Records an outcome without holding up the result it is from.
  public static recordInBackground(outcome: ProbeCheckOutcome): void {
    ProbeAgreementStore.record(outcome).catch((err: unknown) => {
      logger.debug(
        `ProbeAgreementStore.record failed: ${err instanceof Error ? err.message : String(err)}`,
      );
    });
  }

  // Whether the outcome was counted against another probe's.
  public static async record(outcome: ProbeCheckOutcome): Promise<boolean> {
    if (outcome.monitorProbeCount < 2) {
      return false;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return false;
    }

    const nowMs: number = (outcome.now || new Date()).getTime();
    const probeId: string = outcome.probeId.toLowerCase();
    const upKey: string = ProbeAgreementStore.getUpKey(outcome.monitorId);

    try {
      const ups: Record<string, string> =
        (await ProbeAgreementStore.withTimeout(client.hgetall(upKey))) || {};

      let isUpElsewhere: boolean = false;
      const stale: Array<string> = [];

      for (const [upProbeId, upAt] of Object.entries(ups)) {
        const upAtMs: number = Number(upAt);

        if (!Number.isFinite(upAtMs) || nowMs - upAtMs > WINDOW_IN_MS) {
          stale.push(upProbeId);
          continue;
        }

        if (upProbeId !== probeId) {
          isUpElsewhere = true;
        }
      }

      const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();
      let hasCommands: boolean = false;

      if (stale.length > 0) {
        pipeline.hdel(upKey, ...stale);
        hasCommands = true;
      }

      if (outcome.isOnline) {
        pipeline.hset(upKey, probeId, String(nowMs));
        pipeline.expire(upKey, KEY_TTL_IN_SECONDS);
        hasCommands = true;
      }

      if (isUpElsewhere) {
        const minuteKey: string = ProbeAgreementStore.getMinuteKey(
          probeId,
          Math.floor(nowMs / MINUTE_IN_MS),
        );

        pipeline.hincrby(minuteKey, CHECK_COUNT_FIELD, 1);

        if (!outcome.isOnline) {
          pipeline.hincrby(minuteKey, FAILED_COUNT_FIELD, 1);
          pipeline.hset(
            minuteKey,
            `${FAILED_MONITOR_FIELD_PREFIX}${outcome.monitorId.toLowerCase()}`,
            "1",
          );
        }

        pipeline.expire(minuteKey, KEY_TTL_IN_SECONDS);
        hasCommands = true;
      }

      if (hasCommands) {
        await ProbeAgreementStore.withTimeout(pipeline.exec());
      }

      return isUpElsewhere;
    } catch (err) {
      logger.debug(
        `ProbeAgreementStore.record failed for probe ${probeId}: ${err instanceof Error ? err.message : String(err)}`,
      );
      return false;
    }
  }

  /*
   * Whether the probe failed most of its checks of monitors another probe
   * saw up in the last ten minutes: null when it did not, or Valkey could
   * not say.
   */
  public static async getDisagreement(
    probeId: string,
    now: Date = new Date(),
  ): Promise<ProbeDisagreement | null> {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return null;
    }

    try {
      const minute: number = Math.floor(now.getTime() / MINUTE_IN_MS);
      const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();

      for (let i: number = 0; i < PROBE_DISAGREEMENT_WINDOW_MINUTES; i++) {
        pipeline.hgetall(ProbeAgreementStore.getMinuteKey(probeId, minute - i));
      }

      const results: Array<[Error | null, unknown]> | null =
        await ProbeAgreementStore.withTimeout(pipeline.exec());

      let checkCount: number = 0;
      let failedCheckCount: number = 0;
      const failedMonitors: Set<string> = new Set<string>();

      for (const [err, value] of results || []) {
        if (err || !value || typeof value !== "object") {
          continue;
        }

        for (const [field, count] of Object.entries(
          value as Record<string, string>,
        )) {
          if (field === CHECK_COUNT_FIELD) {
            checkCount += ProbeAgreementStore.readCount(count);
          } else if (field === FAILED_COUNT_FIELD) {
            failedCheckCount += ProbeAgreementStore.readCount(count);
          } else if (field.startsWith(FAILED_MONITOR_FIELD_PREFIX)) {
            failedMonitors.add(field);
          }
        }
      }

      return ProbeDisagreementUtil.getVerdict({
        checkCount: checkCount,
        failedCheckCount: failedCheckCount,
        monitorCount: failedMonitors.size,
      });
    } catch (err) {
      logger.debug(
        `ProbeAgreementStore.getDisagreement failed for probe ${probeId}: ${err instanceof Error ? err.message : String(err)}`,
      );
      return null;
    }
  }

  private static readCount(value: unknown): number {
    const count: number = Number(value);

    return Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
  }

  private static async withTimeout<T>(operation: Promise<T>): Promise<T> {
    let timer: ReturnType<typeof setTimeout> | undefined = undefined;

    const timeout: Promise<never> = new Promise<never>(
      (_resolve: (value: never) => void, reject: (err: Error) => void) => {
        timer = setTimeout(() => {
          reject(new Error("ProbeAgreementStore Redis operation timed out"));
        }, REDIS_OP_TIMEOUT_MS);
        timer.unref?.();
      },
    );

    try {
      return await Promise.race([operation, timeout]);
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }
  }
}
