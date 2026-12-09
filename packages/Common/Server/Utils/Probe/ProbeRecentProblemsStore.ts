import Redis, { ClientType } from "../../Infrastructure/Redis";
import logger from "../Logger";
import { redactLogString } from "../LogRedaction";
import ObjectID from "../../../Types/ObjectID";
import ProbeRecentProblemsUtil, {
  MAX_PROBE_RECENT_PROBLEMS_REPLICAS,
  PROBE_RECENT_PROBLEMS_TTL_SECONDS,
  ProbeDisconnection,
  ProbeRecentLogLine,
  ProbeRecentProblems,
  ProbeRecentProblemsReport,
  ProbeReplicaRecentProblems,
  ProbeSelfTestStage,
} from "../../../Types/Probe/ProbeRecentProblems";

/*
 * WHAT WENT WRONG ON A PROBE, KEPT FOR ITS PAGE (#12964).
 *
 * Each replica of a probe sends, with its check-in, what is new since its
 * last one: its warnings and errors, the times it could not reach
 * OneUptime, and the settings it started with (Types/Probe/
 * ProbeRecentProblems). They are kept here, in Valkey, never in Postgres:
 *
 *   - one hash per probe (probe-recent-problems:<probe id>), a field per
 *     replica, which keeps what that replica sent in the last 24 hours:
 *     its latest lines and disconnections within the bounds, and its
 *     startup settings;
 *   - the hash expires 24 hours after a replica last sent anything, and a
 *     replica not heard from in 24 hours is left out when it is read; at
 *     most MAX_PROBE_RECENT_PROBLEMS_REPLICAS replicas, the ones heard from
 *     longest ago dropped first;
 *   - every text is redacted again as a log line is (LogRedaction): a
 *     probe of an older or another make may not have;
 *   - each Valkey call is bounded by a 250 ms deadline, nothing here
 *     throws, and a check-in never waits for it.
 */

export const PROBE_RECENT_PROBLEMS_KEY_PREFIX: string =
  "probe-recent-problems:";
const REDIS_OP_TIMEOUT_MS: number = 250;

export default class ProbeRecentProblemsStore {
  /*
   * A probe's id as its hash is kept under: lower-cased, as Postgres stores
   * a uuid, so a page that names it in another case finds what it sent.
   */
  public static keyFor(probeId: ObjectID | string): string {
    return `${PROBE_RECENT_PROBLEMS_KEY_PREFIX}${probeId.toString().trim().toLowerCase()}`;
  }

  private static async withTimeout<T>(operation: Promise<T>): Promise<T> {
    let timer: ReturnType<typeof setTimeout> | undefined = undefined;

    const timeout: Promise<never> = new Promise<never>(
      (_resolve: (value: never) => void, reject: (err: Error) => void) => {
        timer = setTimeout(() => {
          reject(
            new Error("ProbeRecentProblemsStore Redis operation timed out"),
          );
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

  private static isFresh(
    replica: ProbeReplicaRecentProblems,
    nowMs: number,
  ): boolean {
    const receivedAtMs: number = Date.parse(replica.receivedAt);

    return (
      Number.isFinite(receivedAtMs) &&
      nowMs - receivedAtMs <= PROBE_RECENT_PROBLEMS_TTL_SECONDS * 1000
    );
  }

  private static readKept(
    value: string | null | undefined,
  ): ProbeReplicaRecentProblems | null {
    if (!value) {
      return null;
    }

    try {
      return ProbeRecentProblemsUtil.readReplica(JSON.parse(value));
    } catch {
      return null;
    }
  }

  // Every text of a report, redacted as a log line is.
  public static redact(
    report: ProbeRecentProblemsReport,
  ): ProbeRecentProblemsReport {
    const redactText: (text: string | null) => string | null = (
      text: string | null,
    ): string | null => {
      return text === null ? null : redactLogString(text);
    };

    return {
      ...report,
      startupSettings: redactText(report.startupSettings),
      lines: report.lines.map(
        (line: ProbeRecentLogLine): ProbeRecentLogLine => {
          return { ...line, message: redactLogString(line.message) };
        },
      ),
      disconnections: report.disconnections.map(
        (disconnection: ProbeDisconnection): ProbeDisconnection => {
          return {
            ...disconnection,
            error: redactText(disconnection.error),
            selfTest: disconnection.selfTest
              ? {
                  ...disconnection.selfTest,
                  stages: disconnection.selfTest.stages.map(
                    (stage: ProbeSelfTestStage): ProbeSelfTestStage => {
                      return { ...stage, error: redactText(stage.error) };
                    },
                  ),
                }
              : null,
          };
        },
      ),
    };
  }

  /*
   * Keeps what one replica of a probe sent with a check-in. True when it
   * was kept; false for nothing to keep, or when Valkey could not be
   * written. Never throws.
   */
  public static async record(data: {
    probeId: ObjectID | string;
    report: unknown;
    now?: Date | undefined;
  }): Promise<boolean> {
    const now: Date = data.now || new Date();
    const parsed: ProbeRecentProblemsReport | null =
      ProbeRecentProblemsUtil.readReport(data.report);

    if (!parsed || ProbeRecentProblemsUtil.isEmpty(parsed)) {
      return false;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return false;
    }

    const redisKey: string = ProbeRecentProblemsStore.keyFor(data.probeId);

    try {
      const report: ProbeRecentProblemsReport =
        ProbeRecentProblemsStore.redact(parsed);

      const keptValue: string | null =
        await ProbeRecentProblemsStore.withTimeout(
          client.hget(redisKey, report.instanceId),
        );

      const kept: ProbeReplicaRecentProblems | null =
        ProbeRecentProblemsStore.readKept(keptValue);

      const merged: ProbeReplicaRecentProblems = ProbeRecentProblemsUtil.merge({
        kept:
          kept && ProbeRecentProblemsStore.isFresh(kept, now.getTime())
            ? kept
            : null,
        report,
        receivedAt: now,
      });

      const [, , replicaCount] = await ProbeRecentProblemsStore.withTimeout(
        Promise.all([
          client.hset(
            redisKey,
            report.instanceId,
            JSON.stringify(ProbeRecentProblemsUtil.toJSON(merged)),
          ),
          client.expire(redisKey, PROBE_RECENT_PROBLEMS_TTL_SECONDS),
          client.hlen(redisKey),
        ]),
      );

      if (replicaCount > MAX_PROBE_RECENT_PROBLEMS_REPLICAS) {
        await ProbeRecentProblemsStore.prune({
          client,
          redisKey,
          nowMs: now.getTime(),
          keepInstanceId: report.instanceId,
        });
      }

      return true;
    } catch (err) {
      logger.debug(
        `ProbeRecentProblemsStore.record failed for ${data.probeId.toString()}: ${err instanceof Error ? err.message : String(err)}`,
      );
      return false;
    }
  }

  /*
   * Drops the replicas that cannot be read or were not heard from in 24
   * hours, then the ones heard from longest ago, to keep the hash within
   * MAX_PROBE_RECENT_PROBLEMS_REPLICAS.
   */
  private static async prune(data: {
    client: ClientType;
    redisKey: string;
    nowMs: number;
    keepInstanceId: string;
  }): Promise<void> {
    const raw: Record<string, string> | null =
      await ProbeRecentProblemsStore.withTimeout(
        data.client.hgetall(data.redisKey),
      );

    if (!raw) {
      return;
    }

    const fieldsToDelete: Array<string> = [];
    const surviving: Array<{ field: string; receivedAtMs: number }> = [];

    for (const [field, value] of Object.entries(raw)) {
      if (field === data.keepInstanceId) {
        continue;
      }

      const kept: ProbeReplicaRecentProblems | null =
        ProbeRecentProblemsStore.readKept(value);

      if (!kept || !ProbeRecentProblemsStore.isFresh(kept, data.nowMs)) {
        fieldsToDelete.push(field);
        continue;
      }

      surviving.push({ field, receivedAtMs: Date.parse(kept.receivedAt) });
    }

    const maxOthers: number = Math.max(
      0,
      MAX_PROBE_RECENT_PROBLEMS_REPLICAS - 1,
    );

    if (surviving.length > maxOthers) {
      surviving.sort(
        (
          a: { field: string; receivedAtMs: number },
          b: { field: string; receivedAtMs: number },
        ): number => {
          return a.receivedAtMs - b.receivedAtMs;
        },
      );

      for (const entry of surviving.slice(0, surviving.length - maxOthers)) {
        fieldsToDelete.push(entry.field);
      }
    }

    if (fieldsToDelete.length > 0) {
      await ProbeRecentProblemsStore.withTimeout(
        data.client.hdel(data.redisKey, ...fieldsToDelete),
      );
    }
  }

  /*
   * What a probe's replicas sent in the last 24 hours, the one heard from
   * last first. No replica when none sent anything, or Valkey could not be
   * read. Never throws.
   */
  public static async read(
    probeId: ObjectID | string,
    now: Date = new Date(),
  ): Promise<ProbeRecentProblems> {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return { replicas: [] };
    }

    try {
      const raw: Record<string, string> | null =
        await ProbeRecentProblemsStore.withTimeout(
          client.hgetall(ProbeRecentProblemsStore.keyFor(probeId)),
        );

      const replicas: Array<ProbeReplicaRecentProblems> = [];

      for (const value of Object.values(raw || {})) {
        const kept: ProbeReplicaRecentProblems | null =
          ProbeRecentProblemsStore.readKept(value);

        if (kept && ProbeRecentProblemsStore.isFresh(kept, now.getTime())) {
          replicas.push(kept);
        }
      }

      return {
        replicas: ProbeRecentProblemsUtil.lastHeardFirst(replicas).slice(
          0,
          MAX_PROBE_RECENT_PROBLEMS_REPLICAS,
        ),
      };
    } catch (err) {
      logger.debug(
        `ProbeRecentProblemsStore.read failed for ${probeId.toString()}: ${err instanceof Error ? err.message : String(err)}`,
      );
      return { replicas: [] };
    }
  }
}
