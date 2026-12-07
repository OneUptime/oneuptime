import Redis, { ClientType } from "../../Infrastructure/Redis";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import SnmpTrapReceiverUtil, {
  SnmpTrapReceiverReport,
} from "../../../Types/Probe/SnmpTrapReceiver";
import logger from "../Logger";

/*
 * A PROBE'S REPLICAS' SNMP TRAP RECEIVERS, KEPT TOGETHER.
 *
 * Each replica of a probe runs its own SNMP trap receiver and reports it
 * every thirty seconds (POST /probe/snmp-trap/receiver): the traps it took
 * and the SNMPv3 traps it refused - and a trap reaches one replica. The
 * probe's report used to be what the last replica to report said, so the
 * probe's page and its devices' pages showed one replica's refusals, then
 * another's, and when the probe last took a trap went back and forth.
 *
 * Now each replica says which it is (probeInstanceId), and its latest
 * report is kept in Valkey, in one hash per probe, field by replica. A
 * replica's report counts for SNMP_TRAP_RECEIVER_REPLICA_FRESH_MS after it
 * was made: a replica that stopped reporting - its pod replaced, or scaled
 * away - drops out after that, as its refusals went with its memory. What
 * is kept for the probe is its replicas' latest reports merged
 * (SnmpTrapReceiverUtil.mergeReports): every replica keeps the same report,
 * and the probe's row is written only when what they saw together changes.
 *
 * Never a reason to fail a report: a probe that sends no ID (one older than
 * this), or a Valkey that cannot be reached, keeps the replica's own report,
 * as before. A report holds no secret: its refusals name source addresses
 * and user names, which SNMPv3 sends in the clear, and which the probe's
 * row keeps anyway.
 */

// How long a replica's report counts after it was made: four of its reports, thirty seconds apart.
export const SNMP_TRAP_RECEIVER_REPLICA_FRESH_MS: number = 2 * 60 * 1000;

// How long a probe's replicas' reports are kept after the last of them: a probe that stops reporting leaves nothing behind.
export const SNMP_TRAP_RECEIVER_REPLICA_REPORTS_EXPIRE_SECONDS: number =
  10 * 60;

// The most replicas' reports merged for one probe, the most recent first.
export const MAX_SNMP_TRAP_RECEIVER_REPLICAS: number = 100;

// Where a probe's replicas' reports are kept.
export function getReplicaReportsKey(probeId: ObjectID): string {
  return `snmp-trap-receiver-replica-reports:${probeId.toString()}`;
}

// One replica's report as it is kept, with when it was made.
export interface ReplicaReport {
  reportedAtMs: number;
  report: SnmpTrapReceiverReport;
}

export function writeReplicaReport(replica: ReplicaReport): string {
  return JSON.stringify({ at: replica.reportedAtMs, report: replica.report });
}

/*
 * A replica's report as it was kept, read back with the rules a probe's
 * report is read by (sanitizeReport); null for anything that is not one.
 */
export function readReplicaReport(
  value: string | null | undefined,
): ReplicaReport | null {
  if (!value) {
    return null;
  }

  let kept: unknown;

  try {
    kept = JSON.parse(value);
  } catch {
    return null;
  }

  if (!kept || typeof kept !== "object" || Array.isArray(kept)) {
    return null;
  }

  const reportedAtMs: unknown = (kept as JSONObject)["at"];

  if (typeof reportedAtMs !== "number" || !Number.isFinite(reportedAtMs)) {
    return null;
  }

  const report: SnmpTrapReceiverReport | null =
    SnmpTrapReceiverUtil.sanitizeReport((kept as JSONObject)["report"]);

  if (!report) {
    return null;
  }

  return { reportedAtMs, report };
}

export default class SnmpTrapReceiverReplicaReports {
  /*
   * A replica's report, kept beside its probe's other replicas', and the
   * report of the probe they make together: this replica's and the others'
   * that are fresh, merged. The replica's own report when it sent no ID,
   * when Valkey cannot be reached, or when keeping it there fails.
   */
  public static async combine(data: {
    probeId: ObjectID;
    instanceId: string | null;
    report: SnmpTrapReceiverReport;
    now?: Date | undefined;
  }): Promise<SnmpTrapReceiverReport> {
    if (!data.instanceId) {
      return data.report;
    }

    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return data.report;
    }

    const nowMs: number = (
      data.now || OneUptimeDate.getCurrentDate()
    ).getTime();
    const key: string = getReplicaReportsKey(data.probeId);

    try {
      await client.hset(
        key,
        data.instanceId,
        writeReplicaReport({ reportedAtMs: nowMs, report: data.report }),
      );
      await client.expire(
        key,
        SNMP_TRAP_RECEIVER_REPLICA_REPORTS_EXPIRE_SECONDS,
      );

      const kept: Record<string, string> = await client.hgetall(key);
      const others: Array<ReplicaReport> = [];
      const gone: Array<string> = [];

      for (const [instanceId, value] of Object.entries(kept)) {
        // This replica's own report is the one it just sent.
        if (instanceId === data.instanceId) {
          continue;
        }

        const replica: ReplicaReport | null = readReplicaReport(value);

        // A clock far ahead counts as stale too: what is fresh is what was made around now.
        if (
          !replica ||
          Math.abs(nowMs - replica.reportedAtMs) >
            SNMP_TRAP_RECEIVER_REPLICA_FRESH_MS
        ) {
          gone.push(instanceId);
          continue;
        }

        others.push(replica);
      }

      if (gone.length > 0) {
        await client.hdel(key, ...gone);
      }

      others.sort((a: ReplicaReport, b: ReplicaReport): number => {
        return b.reportedAtMs - a.reportedAtMs;
      });

      return SnmpTrapReceiverUtil.mergeReports([
        data.report,
        ...others
          .slice(0, MAX_SNMP_TRAP_RECEIVER_REPLICAS - 1)
          .map((replica: ReplicaReport): SnmpTrapReceiverReport => {
            return replica.report;
          }),
      ]);
    } catch (error) {
      logger.warn(
        `Could not keep the SNMP trap receiver report of a replica of probe ${data.probeId.toString()} beside its other replicas'; the replica's own report is kept as the probe's. ${error instanceof Error ? error.message : String(error)}`,
      );

      return data.report;
    }
  }
}
