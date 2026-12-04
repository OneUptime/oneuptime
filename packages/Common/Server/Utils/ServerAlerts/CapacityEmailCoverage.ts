import { getLatestInstanceHealthLog } from "../InstanceHealth/InstanceCapacityReader";
import logger from "../Logger";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../../Models/DatabaseModels/InstanceHealthLog";
import {
  ServerAlertCondition,
  ServerAlertSubject,
} from "../../../Types/ServerSending/ServerAlerts";

/*
 * WHETHER A CAPACITY EMAIL ALREADY TOLD THE MASTER ADMINS (#12787, #12788).
 *
 * Valkey under memory pressure and PostgreSQL near its connection limit are
 * told twice over: by Outage Notifications (ServerAlerts' ValkeyPressure and
 * PostgresConnections) and by the always-on capacity emails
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
 */

const CAPACITY_EVENT_OF: Partial<
  Record<ServerAlertSubject, InstanceHealthLogEventType>
> = {
  [ServerAlertSubject.ValkeyPressure]:
    InstanceHealthLogEventType.ValkeyCapacityNotification,
  [ServerAlertSubject.PostgresConnections]:
    InstanceHealthLogEventType.PostgresConnectionCapacityNotification,
};

// How long a capacity email that said a condition is over speaks for it.
export const CAPACITY_RESOLVED_EMAIL_COVERS_MS: number = 60 * 60 * 1000;

// The metadata a Resolved row keeps when its email went out (InstanceHealthNotification).
export const RESOLVED_EMAIL_DELIVERED_KEY: string = "resolvedEmailDelivered";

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
}
