import Redis, { ClientType } from "../../Infrastructure/Redis";
import logger from "../Logger";
import ObjectID from "../../../Types/ObjectID";
import {
  PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE,
  PROBE_REPLICA_DIAGNOSTICS_TTL_SECONDS,
  ProbeFleetDiagnosticsSummary,
  ProbeFleetProbeDiagnostics,
  ProbeReplicaDiagnostics,
  ProbeReplicaEvaluation,
  ProbeReplicaIssueKind,
  evaluateProbeReplicaDiagnostics,
  parseProbeReplicaDiagnostics,
} from "../../../Types/Probe/ProbeReplicaDiagnostics";

/*
 * Ephemeral Valkey/Redis store for per-replica probe self-diagnostics reported
 * on POST /alive (#12026).
 *
 * Zero Postgres schema changes and zero impact on /alive availability:
 *   - Writes and reads are bounded by a strict 250ms timeout and fail open.
 *   - Each probe maps to one small Redis Hash (instanceId -> JSON snapshot)
 *     with a 5-minute TTL and a hard cap of 200 replicas per probe.
 *   - Reads also discard individual replica entries whose reportedAt is older
 *     than the TTL so terminated pods expire even while sibling replicas keep
 *     refreshing the probe hash key.
 */

export const PROBE_REPLICA_DIAGNOSTICS_KEY_PREFIX: string =
  "probe-replica-diagnostics:";
const REDIS_OP_TIMEOUT_MS: number = 250;
const FLEET_READ_BATCH_SIZE: number = 20;

export interface FleetProbeDescriptor {
  id: ObjectID | string;
  name?: string | undefined;
}

export default class ProbeReplicaDiagnosticsStore {
  public static keyFor(probeId: ObjectID | string): string {
    return `${PROBE_REPLICA_DIAGNOSTICS_KEY_PREFIX}${probeId.toString()}`;
  }

  private static async withTimeout<T>(operation: Promise<T>): Promise<T> {
    let timer: ReturnType<typeof setTimeout> | undefined = undefined;

    const timeout: Promise<never> = new Promise<never>(
      (_resolve: (value: never) => void, reject: (err: Error) => void) => {
        timer = setTimeout(() => {
          reject(
            new Error("ProbeReplicaDiagnosticsStore Redis operation timed out"),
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
    snapshot: ProbeReplicaDiagnostics,
    nowMs: number,
  ): boolean {
    const reportedAtMs: number = new Date(snapshot.reportedAt).getTime();

    if (Number.isNaN(reportedAtMs)) {
      return false;
    }

    const ttlMs: number = PROBE_REPLICA_DIAGNOSTICS_TTL_SECONDS * 1000;
    return nowMs - reportedAtMs <= ttlMs;
  }

  /*
   * Persists one replica's validated diagnostics snapshot in Valkey under the
   * probe's bounded hash key. Best-effort and never throws.
   */
  public static async recordReplicaDiagnostics(data: {
    probeId: ObjectID | string;
    diagnostics: ProbeReplicaDiagnostics | unknown;
    now?: Date | undefined;
  }): Promise<boolean> {
    const now: Date = data.now || new Date();
    const parsed: ProbeReplicaDiagnostics | null = parseProbeReplicaDiagnostics(
      data.diagnostics,
      now,
    );

    if (!parsed) {
      return false;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return false;
    }

    const probeIdStr: string = data.probeId.toString();
    const redisKey: string = ProbeReplicaDiagnosticsStore.keyFor(probeIdStr);

    try {
      const serialized: string = JSON.stringify(parsed);

      const [, , hashLen] = await ProbeReplicaDiagnosticsStore.withTimeout(
        Promise.all([
          client.hset(redisKey, parsed.instanceId, serialized),
          client.expire(redisKey, PROBE_REPLICA_DIAGNOSTICS_TTL_SECONDS),
          client.hlen(redisKey),
        ]),
      );

      if (hashLen > PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE) {
        await ProbeReplicaDiagnosticsStore.pruneExcessReplicas({
          client,
          redisKey,
          nowMs: now.getTime(),
          keepInstanceId: parsed.instanceId,
        });
      }

      return true;
    } catch (err) {
      logger.debug(
        `ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics failed for ${probeIdStr}: ${err instanceof Error ? err.message : String(err)}`,
      );
      return false;
    }
  }

  /*
   * Keeps each probe hash strictly capped at MAX_REPLICAS_PER_PROBE entries:
   * drops unparseable and expired replicas first, then evicts the oldest
   * entries by reportedAt until within cap.
   */
  private static async pruneExcessReplicas(data: {
    client: ClientType;
    redisKey: string;
    nowMs: number;
    keepInstanceId: string;
  }): Promise<void> {
    const raw: Record<string, string> | null =
      await ProbeReplicaDiagnosticsStore.withTimeout(
        data.client.hgetall(data.redisKey),
      );

    if (!raw) {
      return;
    }

    const fieldsToDelete: Array<string> = [];
    const surviving: Array<{ field: string; reportedAtMs: number }> = [];

    for (const [field, value] of Object.entries(raw)) {
      if (field === data.keepInstanceId) {
        continue;
      }

      let parsed: ProbeReplicaDiagnostics | null = null;
      try {
        parsed = parseProbeReplicaDiagnostics(JSON.parse(value));
      } catch {
        parsed = null;
      }

      if (
        !parsed ||
        !ProbeReplicaDiagnosticsStore.isFresh(parsed, data.nowMs)
      ) {
        fieldsToDelete.push(field);
        continue;
      }

      surviving.push({
        field,
        reportedAtMs: new Date(parsed.reportedAt).getTime(),
      });
    }

    const maxOtherEntries: number = Math.max(
      0,
      PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE - 1,
    );

    if (surviving.length > maxOtherEntries) {
      surviving.sort(
        (
          a: { field: string; reportedAtMs: number },
          b: { field: string; reportedAtMs: number },
        ): number => {
          return a.reportedAtMs - b.reportedAtMs;
        },
      );

      const overflowCount: number = surviving.length - maxOtherEntries;
      for (let i: number = 0; i < overflowCount; i++) {
        fieldsToDelete.push(surviving[i]!.field);
      }
    }

    if (fieldsToDelete.length > 0) {
      await ProbeReplicaDiagnosticsStore.withTimeout(
        data.client.hdel(data.redisKey, ...fieldsToDelete),
      );
    }
  }

  /*
   * Reads fresh per-replica diagnostics snapshots for one probe. Fails open
   * with an empty array when Redis is disconnected, times out, or has no data.
   */
  public static async getProbeReplicaDiagnostics(
    probeId: ObjectID | string,
    now: Date = new Date(),
  ): Promise<Array<ProbeReplicaDiagnostics>> {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return [];
    }

    const probeIdStr: string = probeId.toString();

    try {
      const raw: Record<string, string> | null =
        await ProbeReplicaDiagnosticsStore.withTimeout(
          client.hgetall(ProbeReplicaDiagnosticsStore.keyFor(probeIdStr)),
        );

      if (!raw || Object.keys(raw).length === 0) {
        return [];
      }

      const nowMs: number = now.getTime();
      const replicas: Array<ProbeReplicaDiagnostics> = [];

      for (const value of Object.values(raw)) {
        try {
          const parsed: ProbeReplicaDiagnostics | null =
            parseProbeReplicaDiagnostics(JSON.parse(value), now);

          if (parsed && ProbeReplicaDiagnosticsStore.isFresh(parsed, nowMs)) {
            replicas.push(parsed);
          }
        } catch {
          // Ignore malformed entries.
        }
      }

      replicas.sort(
        (a: ProbeReplicaDiagnostics, b: ProbeReplicaDiagnostics): number => {
          const hostCmp: number = a.hostname.localeCompare(b.hostname);
          return hostCmp !== 0
            ? hostCmp
            : a.instanceId.localeCompare(b.instanceId);
        },
      );

      return replicas;
    } catch (err) {
      logger.debug(
        `ProbeReplicaDiagnosticsStore.getProbeReplicaDiagnostics failed for ${probeIdStr}: ${err instanceof Error ? err.message : String(err)}`,
      );
      return [];
    }
  }

  /*
   * Loads and evaluates replica diagnostics across a list of probes for Admin
   * Health Doctor (#12025) and Support Bundle. Reads in bounded batches and
   * fails open when Valkey is unavailable.
   */
  public static async getFleetReplicaDiagnostics(
    probes: ReadonlyArray<FleetProbeDescriptor>,
    now: Date = new Date(),
  ): Promise<ProbeFleetDiagnosticsSummary> {
    const probeDiagnostics: Array<ProbeFleetProbeDiagnostics> = [];
    const issueCountsByKind: Partial<Record<ProbeReplicaIssueKind, number>> =
      {};
    let totalReplicaCount: number = 0;
    let unhealthyReplicaCount: number = 0;

    for (let i: number = 0; i < probes.length; i += FLEET_READ_BATCH_SIZE) {
      const chunk: ReadonlyArray<FleetProbeDescriptor> = probes.slice(
        i,
        i + FLEET_READ_BATCH_SIZE,
      );

      const chunkResults: Array<ProbeFleetProbeDiagnostics> = await Promise.all(
        chunk.map(
          async (
            probe: FleetProbeDescriptor,
          ): Promise<ProbeFleetProbeDiagnostics> => {
            const probeIdStr: string = probe.id.toString();
            const replicas: Array<ProbeReplicaDiagnostics> =
              await ProbeReplicaDiagnosticsStore.getProbeReplicaDiagnostics(
                probeIdStr,
                now,
              );
            const evaluation: ProbeReplicaEvaluation =
              evaluateProbeReplicaDiagnostics(replicas);

            return {
              probeId: probeIdStr,
              probeName: probe.name?.trim() || probeIdStr,
              replicas,
              evaluation,
            };
          },
        ),
      );

      for (const entry of chunkResults) {
        probeDiagnostics.push(entry);
        totalReplicaCount += entry.evaluation.replicaCount;
        unhealthyReplicaCount += entry.evaluation.unhealthyReplicaCount;

        for (const [kind, count] of Object.entries(
          entry.evaluation.issueCountsByKind,
        )) {
          if (typeof count === "number" && count > 0) {
            const issueKind: ProbeReplicaIssueKind =
              kind as ProbeReplicaIssueKind;
            issueCountsByKind[issueKind] =
              (issueCountsByKind[issueKind] || 0) + count;
          }
        }
      }
    }

    return {
      probes: probeDiagnostics,
      totalReplicaCount,
      unhealthyReplicaCount,
      issueCountsByKind,
    };
  }
}
