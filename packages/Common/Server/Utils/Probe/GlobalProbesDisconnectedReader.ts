import MonitorProbeService, {
  Service as MonitorProbeServiceClass,
} from "../../Services/MonitorProbeService";
import ProbeService from "../../Services/ProbeService";
import Probe, {
  ProbeConnectionStatus,
} from "../../../Models/DatabaseModels/Probe";
import { SubscriptionStatusUtil } from "../../../Types/Billing/SubscriptionStatus";
import OneUptimeDate from "../../../Types/Date";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import GlobalProbesDisconnectedUtil, {
  DisconnectedGlobalProbe,
  GlobalProbesDisconnected,
  ReportingGlobalProbe,
} from "../../../Types/Probe/GlobalProbesDisconnected";

/*
 * WHICH GLOBAL PROBES STOPPED REPORTING, AND WHAT THEY LEAVE OF THEIR
 * MONITORS (#12953; Types/Probe/GlobalProbesDisconnected says what is said
 * of them, and where).
 *
 * Every global probe is read - they are few - with whether it is Connected
 * and when it last reported, as Workers Probe:UpdateConnectionStatus keeps
 * them. For those Disconnected that reported once, one grouped statement
 * counts their monitors and those no other Connected probe is enabled on.
 * OneUptime Health reads it (App/API/AdminHealth), and so do the master
 * admins' Outage Notifications (Workers' ServerAlerts) each time they look:
 * one reader, so the two never disagree about which probe stopped. A row
 * left behind - no monitor, and silent for more than a month - is left out
 * here, for both.
 */

/*
 * $1 the probes' ids, $2 ProbeConnectionStatus.Connected, $3 the served
 * subscription statuses. A row per probe that has monitors: those it is
 * enabled on that a probe would be handed now, by the probes' own rule
 * (MonitorProbeService.getProbeableSql), and of those, the ones no other
 * Connected probe - global, or the project's own - is enabled on.
 */
export const GLOBAL_PROBES_DISCONNECTED_STATEMENT: string = `
  SELECT
    "monitorsOfProbe"."probeId" AS "probeId",
    COUNT(*)::int AS "monitors",
    COUNT(*) FILTER (WHERE "monitorsOfProbe"."isUnchecked")::int AS "unchecked"
  FROM (
    SELECT DISTINCT
      mp."probeId",
      mp."monitorId",
      NOT EXISTS (
        SELECT 1
        FROM "MonitorProbe" other_row
        INNER JOIN "Probe" other_probe
          ON other_probe."_id" = other_row."probeId"
        WHERE other_row."monitorId" = mp."monitorId"
          AND other_row."probeId" <> mp."probeId"
          AND other_row."isEnabled" = true
          AND other_row."deletedAt" IS NULL
          AND other_probe."deletedAt" IS NULL
          AND other_probe."connectionStatus" = $2
      ) AS "isUnchecked"
    FROM "MonitorProbe" mp
    INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"
    INNER JOIN "Project" p ON mp."projectId" = p."_id"
    WHERE mp."probeId" = ANY($1::uuid[])
      AND mp."isEnabled" = true
      AND ${MonitorProbeServiceClass.getProbeableSql("$3")}
  ) AS "monitorsOfProbe"
  GROUP BY "monitorsOfProbe"."probeId"
`;

// Runs the statement; for tests, one of their own.
export type GlobalProbesDisconnectedQueryRunner = (
  sql: string,
  parameters: Array<unknown>,
) => Promise<unknown>;

// What the statement counted of one probe.
interface MonitorCounts {
  monitors: number;
  unchecked: number;
}

// A count the statement sent, or 0 for anything that is not one.
const readCount: (value: unknown) => number = (value: unknown): number => {
  const count: number = Number(value);

  return Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
};

export default class GlobalProbesDisconnectedReader {
  public static async read(options?: {
    now?: Date | undefined;
    runQuery?: GlobalProbesDisconnectedQueryRunner | undefined;
  }): Promise<GlobalProbesDisconnected> {
    const probes: Array<Probe> = await ProbeService.findBy({
      query: {
        isGlobalProbe: true,
      },
      select: {
        _id: true,
        name: true,
        connectionStatus: true,
        lastAlive: true,
      },
      skip: 0,
      limit: LIMIT_MAX,
      props: {
        isRoot: true,
      },
    });

    return await GlobalProbesDisconnectedReader.fromProbes({
      probes: probes,
      now: options?.now || OneUptimeDate.getCurrentDate(),
      runQuery:
        options?.runQuery ||
        ((sql: string, parameters: Array<unknown>): Promise<unknown> => {
          return MonitorProbeService.getRepository().manager.query(
            sql,
            parameters,
          );
        }),
    });
  }

  /*
   * The global probes read, as they stand: those Connected, and those
   * Disconnected that reported once with what they leave of their
   * monitors, but for a row left behind. The statement runs only when one
   * is Disconnected.
   */
  public static async fromProbes(data: {
    probes: Array<Probe>;
    now: Date;
    runQuery: GlobalProbesDisconnectedQueryRunner;
  }): Promise<GlobalProbesDisconnected> {
    const reporting: Array<ReportingGlobalProbe> = [];
    const stopped: Array<{ id: string; name: string; lastAlive: string }> = [];

    for (const probe of data.probes) {
      const id: string = probe.id?.toString() || "";

      if (!id) {
        continue;
      }

      if (probe.connectionStatus === ProbeConnectionStatus.Connected) {
        reporting.push({ id: id, name: probe.name || "" });
        continue;
      }

      if (probe.connectionStatus !== ProbeConnectionStatus.Disconnected) {
        continue;
      }

      // One that never reported has not stopped: nobody started it yet.
      const lastAlive: Date | null = probe.lastAlive
        ? OneUptimeDate.fromString(probe.lastAlive)
        : null;

      if (lastAlive && !Number.isNaN(lastAlive.getTime())) {
        stopped.push({
          id: id,
          name: probe.name || "",
          lastAlive: lastAlive.toISOString(),
        });
      }
    }

    if (stopped.length === 0) {
      return { disconnected: [], reporting: reporting };
    }

    const counts: Map<string, MonitorCounts> =
      GlobalProbesDisconnectedReader.readCounts(
        await data.runQuery(GLOBAL_PROBES_DISCONNECTED_STATEMENT, [
          stopped.map((probe: { id: string }): string => {
            return probe.id;
          }),
          ProbeConnectionStatus.Connected,
          SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        ]),
      );

    const disconnected: Array<DisconnectedGlobalProbe> = stopped
      .map(
        (probe: {
          id: string;
          name: string;
          lastAlive: string;
        }): DisconnectedGlobalProbe => {
          const count: MonitorCounts | undefined = counts.get(
            probe.id.toLowerCase(),
          );

          return {
            id: probe.id,
            name: probe.name,
            lastAlive: probe.lastAlive,
            monitors: count?.monitors || 0,
            unchecked: Math.min(count?.unchecked || 0, count?.monitors || 0),
          };
        },
      )
      .filter((probe: DisconnectedGlobalProbe): boolean => {
        return !GlobalProbesDisconnectedUtil.isLeftBehind(probe, data.now);
      });

    return { disconnected: disconnected, reporting: reporting };
  }

  // The statement's rows, by probe; a row it cannot read counts nothing.
  public static readCounts(answer: unknown): Map<string, MonitorCounts> {
    const counts: Map<string, MonitorCounts> = new Map<string, MonitorCounts>();

    for (const row of Array.isArray(answer) ? answer : []) {
      const probeId: unknown = (row as Record<string, unknown> | null)?.[
        "probeId"
      ];

      if (typeof probeId !== "string" || !probeId) {
        continue;
      }

      counts.set(probeId.toLowerCase(), {
        monitors: readCount((row as Record<string, unknown>)["monitors"]),
        unchecked: readCount((row as Record<string, unknown>)["unchecked"]),
      });
    }

    return counts;
  }
}
