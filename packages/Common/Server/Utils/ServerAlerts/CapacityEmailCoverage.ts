import { getLatestInstanceHealthLog } from "../InstanceHealth/InstanceCapacityReader";
import logger from "../Logger";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../../Models/DatabaseModels/InstanceHealthLog";
import { InstallationHealthFindingId } from "../../../Types/InstallationHealth/InstallationHealth";
import {
  ServerAlertCondition,
  ServerAlertSubject,
} from "../../../Types/ServerSending/ServerAlerts";

/*
 * WHETHER A CAPACITY EMAIL ALREADY TOLD THE MASTER ADMINS (#12787, #12788).
 *
 * Valkey under memory pressure, PostgreSQL near its connection limit and
 * ClickHouse's disk almost full (#12783) are told twice over: by Outage
 * Notifications (ServerAlerts' ValkeyPressure, PostgresConnections and
 * ClickhouseDisk) and by the always-on capacity emails
 * (Workers/Jobs/InstanceHealth/EvaluateInstanceCapacity), which go to every
 * master admin's own address. While a capacity email speaks for one of
 * them, the master admins' own email (ServerAlertChannel.MasterAdmins) does
 * not say it again: one condition, one message to each destination.
 *
 * A capacity email speaks for a failing one while its notification is out
 * (NotificationActive: delivered), and for one working again while it is
 * out still, or once it said it is over (a Resolved row that emailed it,
 * within the hour). Anything it cannot read speaks for nothing: the master
 * admins are told then, rather than not at all.
 *
 * So for what OneUptime Health finds to fix (FindingAlerts, #12788): a
 * queue the workers are behind on, the certificate people get, ClickHouse's
 * disk forecast to fill (#12799), and - on the Enterprise Edition, where a
 * master admin turned them on - Valkey's persistence and PostgreSQL's
 * wraparound each have an email of their own (FINDING_KIND_EMAIL_EVENT). While it is out, a message about the finding
 * is not emailed to the master admins again; once the finding cleared,
 * only an email that said it is over speaks for it.
 */

const CAPACITY_EVENT_OF: Partial<
  Record<ServerAlertSubject, InstanceHealthLogEventType>
> = {
  [ServerAlertSubject.ValkeyPressure]:
    InstanceHealthLogEventType.ValkeyCapacityNotification,
  [ServerAlertSubject.PostgresConnections]:
    InstanceHealthLogEventType.PostgresConnectionCapacityNotification,
  // Emailed by the capacity check since #12783, on the stream it kept.
  [ServerAlertSubject.ClickhouseDisk]:
    InstanceHealthLogEventType.ClickHouseCapacityNotification,
};

// How long a capacity email that said a condition is over speaks for it.
export const CAPACITY_RESOLVED_EMAIL_COVERS_MS: number = 60 * 60 * 1000;

// The metadata a Resolved row keeps when its email went out (InstanceHealthNotification).
export const RESOLVED_EMAIL_DELIVERED_KEY: string = "resolvedEmailDelivered";

// The finding kinds an email of the Workers' own tells, by its stream (#12788).
export const FINDING_KIND_EMAIL_EVENT: Readonly<
  Record<string, InstanceHealthLogEventType>
> = {
  [InstallationHealthFindingId.QueueBacklog]:
    InstanceHealthLogEventType.QueueBacklogNotification,
  [InstallationHealthFindingId.TlsServedCertificate]:
    InstanceHealthLogEventType.ServedCertificateNotification,
  // ClickHouse's disk forecast to fill (#12799): the capacity email says when.
  [InstallationHealthFindingId.ClickhouseDiskForecast]:
    InstanceHealthLogEventType.ClickHouseCapacityNotification,
  [InstallationHealthFindingId.ValkeyPersistenceFailed]:
    InstanceHealthLogEventType.RedisPersistenceFailureNotification,
  [InstallationHealthFindingId.PostgresWraparound]:
    InstanceHealthLogEventType.PostgresWraparoundNotification,
};

export default class CapacityEmailCoverage {
  public static isCovered(subject: ServerAlertSubject): boolean {
    return Boolean(CAPACITY_EVENT_OF[subject]);
  }

  // From the capacity stream's latest row: pure, for the tests.
  public static isToldBy(data: {
    log: InstanceHealthLog | null;
    condition: ServerAlertCondition;
    now: Date;
  }): boolean {
    const log: InstanceHealthLog | null = data.log;

    if (!log) {
      return false;
    }

    if (log.status === InstanceHealthLogStatus.NotificationActive) {
      return true;
    }

    if (
      data.condition !== ServerAlertCondition.Working ||
      log.status !== InstanceHealthLogStatus.Resolved ||
      log.metadata?.[RESOLVED_EMAIL_DELIVERED_KEY] !== true ||
      !log.createdAt
    ) {
      return false;
    }

    const age: number = data.now.getTime() - new Date(log.createdAt).getTime();

    return age >= 0 && age < CAPACITY_RESOLVED_EMAIL_COVERS_MS;
  }

  public static async isToldByCapacityEmail(data: {
    subject: ServerAlertSubject;
    condition: ServerAlertCondition;
    now: Date;
  }): Promise<boolean> {
    const eventType: InstanceHealthLogEventType | undefined =
      CAPACITY_EVENT_OF[data.subject];

    if (!eventType) {
      return false;
    }

    try {
      return CapacityEmailCoverage.isToldBy({
        log: await getLatestInstanceHealthLog(eventType),
        condition: data.condition,
        now: data.now,
      });
    } catch (err) {
      logger.warn(
        `Could not read whether a capacity email told master admins that ${data.subject} is ${data.condition}; their own email says it.`,
      );
      logger.warn(err);
      return false;
    }
  }

  /*
   * From a finding's email stream's latest row: pure, for the tests. Out
   * (NotificationActive) speaks for a finding to fix; only an email that
   * said it is over, within the hour, for one that cleared - the streams
   * that send none would otherwise leave it unsaid.
   */
  public static isFindingToldBy(data: {
    log: InstanceHealthLog | null;
    condition: ServerAlertCondition;
    now: Date;
  }): boolean {
    if (data.condition === ServerAlertCondition.Failing) {
      return data.log?.status === InstanceHealthLogStatus.NotificationActive;
    }

    return (
      data.log?.status === InstanceHealthLogStatus.Resolved &&
      CapacityEmailCoverage.isToldBy(data)
    );
  }

  /*
   * Whether emails of the Workers' own told every master admin what a
   * message about these findings' kinds says: each kind has one, and it
   * speaks for it (isFindingToldBy).
   */
  public static async areFindingsToldByEmail(data: {
    kinds: Array<string>;
    condition: ServerAlertCondition;
    now: Date;
  }): Promise<boolean> {
    if (data.kinds.length === 0) {
      return false;
    }

    for (const kind of data.kinds) {
      const eventType: InstanceHealthLogEventType | undefined =
        FINDING_KIND_EMAIL_EVENT[kind];

      if (!eventType) {
        return false;
      }

      try {
        if (
          !CapacityEmailCoverage.isFindingToldBy({
            log: await getLatestInstanceHealthLog(eventType),
            condition: data.condition,
            now: data.now,
          })
        ) {
          return false;
        }
      } catch (err) {
        logger.warn(
          `Could not read whether an email told master admins of the ${kind} finding; their own email says it.`,
        );
        logger.warn(err);
        return false;
      }
    }

    return true;
  }
}
