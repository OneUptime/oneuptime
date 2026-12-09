import {
  InstallationHealthFinding,
  InstallationHealthFindingId,
} from "../InstallationHealth/InstallationHealth";
import { InstallationHealthHistoryPeriod } from "../InstallationHealth/InstallationHealthHistory";
import {
  NOTIFICATIONS_QUEUE,
  PAGING_QUEUE,
  TELEMETRY_QUEUE,
} from "../InstallationHealth/QueueWorkersHealth";
import {
  NO_SERVER_IMPACT,
  ProjectServerImpactAnswer,
  ServerImpactArea,
} from "./ProjectServerImpact";

/*
 * WHAT A PROJECT'S MEMBERS ARE TOLD OF, FROM WHAT ONEUPTIME HEALTH FOUND
 * (#12798, Types/ServerSending/ProjectServerImpact).
 *
 * Read from the record of OneUptime Health's findings (#12786) - the
 * periods still open, that the latest check saw - and from what the App
 * itself sees now, which the record learns only at its next check, five
 * minutes on: whether ClickHouse answers, and whether it pushes back on
 * inserts. What the App sees wins, so a member is told within seconds when
 * ClickHouse goes and when it comes back.
 *
 *   - telemetry is delayed while ClickHouse does not answer, while it
 *     pushes back on inserts (ClickhouseInsertBackpressure), while it
 *     refuses them - a full disk, a read-only table - in the last ten
 *     minutes (ClickhouseInsertsRefused), while telemetry waits in its
 *     queue (QueueBacklog), and for ten minutes after telemetry was lost
 *     (TelemetryLost). ClickHouse's disk filling is not: telemetry is still
 *     stored until ClickHouse refuses it, which is then said;
 *   - notifications are delayed while the queues that page people and
 *     send notifications are behind (QueueBacklog of WorkerCritical and
 *     WorkerNotifications);
 *   - monitors are checked late while a global probe is behind
 *     (GlobalProbeBehind), or their results wait in their queue
 *     (QueueBacklog of MonitorIngest).
 *
 * Since the earliest of them. A period the record has not seen lately is
 * left out: the record stopped, and nothing is known of it now.
 *
 * Pure: the reader and its tests read the same rules.
 */

// The queue the probes' results wait in: a QueueName value.
export const MONITOR_RESULTS_QUEUE: string = "MonitorIngest";

// How long after telemetry was lost a member is told of it.
export const SERVER_IMPACT_TELEMETRY_LOST_WITHIN_MS: number = 10 * 60 * 1000;

/*
 * A period the record last saw longer ago than this is left out: three
 * checks missed in a row, and one more, as outage notifications leave it
 * out (FindingAlerts' FINDING_ALERT_SEEN_WITHIN_MS).
 */
export const SERVER_IMPACT_SEEN_WITHIN_MS: number = 20 * 60 * 1000;

/*
 * What the App sees now, each null while it is fine, since when this
 * process first saw it while it is not, and undefined while it cannot tell:
 * then the record's finding says.
 */
export interface ServerImpactLive {
  clickhouseDownSince: Date | null | undefined;
  insertBackpressureSince: Date | null | undefined;
}

const queueBacklogKey: (queue: string) => string = (queue: string): string => {
  return `${InstallationHealthFindingId.QueueBacklog}-${queue}`;
};

const isOfKind: (findingKey: string, kind: string) => boolean = (
  findingKey: string,
  kind: string,
): boolean => {
  return findingKey === kind || findingKey.startsWith(`${kind}-`);
};

const timeOf: (value: string | null | undefined) => number | null = (
  value: string | null | undefined,
): number | null => {
  const time: number = value ? Date.parse(value) : NaN;

  return Number.isNaN(time) ? null : time;
};

export default class ProjectServerImpactFindings {
  /*
   * What a finding, by its key, tells a project's members: null for most.
   * A loss of telemetry is told for ten minutes after it ended.
   */
  public static getArea(data: {
    findingKey: string;
    finding: Pick<InstallationHealthFinding, "times"> | null | undefined;
    now: Date;
  }): ServerImpactArea | null {
    const key: string = data.findingKey;

    if (
      key === InstallationHealthFindingId.Clickhouse ||
      key === InstallationHealthFindingId.ClickhouseInsertBackpressure ||
      isOfKind(key, InstallationHealthFindingId.ClickhouseInsertsRefused) ||
      key === queueBacklogKey(TELEMETRY_QUEUE)
    ) {
      return ServerImpactArea.Telemetry;
    }

    if (isOfKind(key, InstallationHealthFindingId.TelemetryLost)) {
      const lostUntil: number | null = timeOf(data.finding?.times?.["to"]);

      return lostUntil !== null &&
        data.now.getTime() - lostUntil <= SERVER_IMPACT_TELEMETRY_LOST_WITHIN_MS
        ? ServerImpactArea.Telemetry
        : null;
    }

    if (
      key === queueBacklogKey(PAGING_QUEUE) ||
      key === queueBacklogKey(NOTIFICATIONS_QUEUE)
    ) {
      return ServerImpactArea.Notifications;
    }

    if (
      isOfKind(key, InstallationHealthFindingId.GlobalProbeBehind) ||
      key === queueBacklogKey(MONITOR_RESULTS_QUEUE)
    ) {
      return ServerImpactArea.Monitors;
    }

    return null;
  }

  // The answer, from the record's periods and what the App sees now.
  public static getAnswer(data: {
    periods: Array<InstallationHealthHistoryPeriod>;
    live: ServerImpactLive;
    now: Date;
  }): ProjectServerImpactAnswer {
    const earliest: Map<ServerImpactArea, number> = new Map();

    const add: (area: ServerImpactArea, since: number) => void = (
      area: ServerImpactArea,
      since: number,
    ): void => {
      const current: number | undefined = earliest.get(area);

      if (current === undefined || since < current) {
        earliest.set(area, since);
      }
    };

    // What the App sees now, over the record's finding of the same.
    const liveOf: Record<string, Date | null | undefined> = {
      [InstallationHealthFindingId.Clickhouse]: data.live.clickhouseDownSince,
      [InstallationHealthFindingId.ClickhouseInsertBackpressure]:
        data.live.insertBackpressureSince,
    };

    for (const period of data.periods) {
      if (period.closedAt || period.clearedAt) {
        continue;
      }

      const lastSeenAt: number | null = timeOf(period.lastSeenAt);
      const openedAt: number | null = timeOf(period.openedAt);

      if (
        lastSeenAt === null ||
        openedAt === null ||
        data.now.getTime() - lastSeenAt > SERVER_IMPACT_SEEN_WITHIN_MS
      ) {
        continue;
      }

      // Fine now, as the App sees it: over, whatever the record still holds.
      if (liveOf[period.findingKey] === null) {
        continue;
      }

      const area: ServerImpactArea | null = ProjectServerImpactFindings.getArea(
        {
          findingKey: period.findingKey,
          finding: period.finding,
          now: data.now,
        },
      );

      if (area) {
        add(area, openedAt);
      }
    }

    for (const since of [
      data.live.clickhouseDownSince,
      data.live.insertBackpressureSince,
    ]) {
      if (since) {
        add(ServerImpactArea.Telemetry, since.getTime());
      }
    }

    const answer: ProjectServerImpactAnswer = { ...NO_SERVER_IMPACT };

    for (const [area, since] of earliest) {
      answer[area] = { since: new Date(since).toISOString() };
    }

    return answer;
  }
}
