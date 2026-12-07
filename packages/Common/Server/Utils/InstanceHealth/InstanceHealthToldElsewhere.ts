import { getLatestInstanceHealthLog } from "./InstanceCapacityReader";
import logger from "../Logger";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../../Models/DatabaseModels/InstanceHealthLog";

/*
 * ONE EMAIL FOR ONE CONDITION (#12788).
 *
 * Valkey's memory, PostgreSQL's connections and PostgreSQL's disk are
 * told by email twice over, to the same master admins: by the always-on
 * capacity emails (Workers' InstanceHealth:EvaluateInstanceCapacity) and,
 * where a master admin turned them on, by the Enterprise Edition's Valkey
 * and PostgreSQL health emails, each at a threshold of its own - the disk
 * against the volume the install names (#12766) on one side, and against
 * the storage limit typed on the PostgreSQL page on the other (#13091).
 * Whichever tells first speaks for both: the other notes the breach as
 * told (TOLD_ELSEWHERE_KEY on its NotificationActive row) and sends
 * nothing until it clears.
 *
 * A stream that was itself told elsewhere speaks for nothing, so two of
 * them never both wait on the other.
 */

export const INSTANCE_HEALTH_TOLD_BY_EACH_OTHER: ReadonlyArray<
  [InstanceHealthLogEventType, InstanceHealthLogEventType]
> = [
  [
    InstanceHealthLogEventType.ValkeyCapacityNotification,
    InstanceHealthLogEventType.RedisMemoryNotification,
  ],
  [
    InstanceHealthLogEventType.PostgresConnectionCapacityNotification,
    InstanceHealthLogEventType.PostgresConnectionSaturationNotification,
  ],
  [
    InstanceHealthLogEventType.PostgresDiskCapacityNotification,
    InstanceHealthLogEventType.PostgresStorageNotification,
  ],
];

// What a NotificationActive row keeps when another stream told its breach.
export const TOLD_ELSEWHERE_KEY: string = "toldElsewhere";

export default class InstanceHealthToldElsewhere {
  // The stream that tells the same condition, or null when none does.
  public static getPartner(
    eventType: InstanceHealthLogEventType,
  ): InstanceHealthLogEventType | null {
    for (const [left, right] of INSTANCE_HEALTH_TOLD_BY_EACH_OTHER) {
      if (left === eventType) {
        return right;
      }

      if (right === eventType) {
        return left;
      }
    }

    return null;
  }

  // Whether a stream's latest row says its own email told the breach.
  public static isTelling(log: InstanceHealthLog | null): boolean {
    return (
      log?.status === InstanceHealthLogStatus.NotificationActive &&
      log.metadata?.[TOLD_ELSEWHERE_KEY] !== true
    );
  }

  /*
   * Whether the stream that tells the same condition told it, and is open
   * still. Anything it cannot read is told nowhere: the email goes out
   * then, rather than not at all.
   */
  public static async isToldElsewhere(
    eventType: InstanceHealthLogEventType,
  ): Promise<boolean> {
    const partner: InstanceHealthLogEventType | null =
      InstanceHealthToldElsewhere.getPartner(eventType);

    if (!partner) {
      return false;
    }

    try {
      return InstanceHealthToldElsewhere.isTelling(
        await getLatestInstanceHealthLog(partner),
      );
    } catch (err) {
      logger.warn(
        `Could not read whether ${partner} told master admins already; ${eventType} tells them.`,
      );
      logger.warn(err);
      return false;
    }
  }
}
