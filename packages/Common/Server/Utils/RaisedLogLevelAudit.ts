import GlobalCache from "../Infrastructure/GlobalCache";
import InstanceHealthLogService from "../Services/InstanceHealthLogService";
import logger, { OPERATOR_NOTICE } from "./Logger";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../Models/DatabaseModels/InstanceHealthLog";
import { JSONObject } from "../../Types/JSON";
import {
  RAISED_LOG_LEVEL_SERVICE_NAMES,
  RaisedLogLevel,
} from "../../Types/AdminDashboard/RaisedLogLevel";

/*
 * THE AUDIT TRAIL OF RAISED LOG LEVELS (#12835).
 *
 * A raise turns on lines config.example.env calls sensitive, so who raised
 * which service's level, to what, and when it went back are recorded where
 * master admins read what was done to this install: OneUptime Health >
 * Instance Logs (InstanceHealthLog), on every edition. And in the server's
 * log, whatever LOG_LEVEL is, as a master admin's other actions are.
 *
 * One entry for each: the raise, with when it goes back; a raise a master
 * admin ended early; and a raise that ran out, written once whichever
 * processes saw it go (a Valkey key claims it). Entries are only added,
 * never changed.
 */

const RAN_OUT_CLAIM_NAMESPACE: string = "log-level-ran-out";

// Long enough for every process that saw the raise to have seen it go.
const RAN_OUT_CLAIM_SECONDS: number = 60 * 60;

/*
 * Claim the one entry that says how `raise` went back: true for the first
 * process to claim it. A raise ended early is claimed until an hour after
 * it would have run out, so that no process that still held it records it
 * as run out as well.
 */
const claimGoingBack: (raise: RaisedLogLevel) => Promise<boolean> = async (
  raise: RaisedLogLevel,
): Promise<boolean> => {
  const leftSeconds: number = Math.max(
    Math.ceil((Date.parse(raise.until) - Date.now()) / 1000),
    0,
  );

  return GlobalCache.setStringIfNotExists(
    RAN_OUT_CLAIM_NAMESPACE,
    `${raise.service}-${raise.until}`,
    "1",
    { expiresInSeconds: leftSeconds + RAN_OUT_CLAIM_SECONDS },
  );
};

const describe: (raise: RaisedLogLevel) => string = (
  raise: RaisedLogLevel,
): string => {
  return `the log level of the ${RAISED_LOG_LEVEL_SERVICE_NAMES[raise.service] || raise.service} to ${raise.level}`;
};

// Who did it, as a sentence starts with them.
const whoDid: (userId: string | null | undefined) => string = (
  userId: string | null | undefined,
): string => {
  return userId ? `Master admin ${userId}` : "A master admin";
};

const metadataOf: (
  raise: RaisedLogLevel,
  extra?: JSONObject | undefined,
) => JSONObject = (
  raise: RaisedLogLevel,
  extra?: JSONObject | undefined,
): JSONObject => {
  return {
    service: raise.service,
    level: raise.level,
    raisedAt: raise.raisedAt,
    until: raise.until,
    raisedByUserId: raise.raisedByUserId,
    ...(extra || {}),
  };
};

const record: (data: {
  eventType: InstanceHealthLogEventType;
  message: string;
  metadata: JSONObject;
  completedAt?: Date | undefined;
}) => Promise<void> = async (data: {
  eventType: InstanceHealthLogEventType;
  message: string;
  metadata: JSONObject;
  completedAt?: Date | undefined;
}): Promise<void> => {
  logger.info(data.message, OPERATOR_NOTICE);

  const log: InstanceHealthLog = new InstanceHealthLog();
  log.eventType = data.eventType;
  log.status = InstanceHealthLogStatus.Succeeded;
  log.message = data.message;
  log.metadata = data.metadata;

  if (data.completedAt) {
    log.completedAt = data.completedAt;
  }

  await InstanceHealthLogService.create({
    data: log,
    props: { isRoot: true },
  });
};

export default class RaisedLogLevelAudit {
  public static async recordRaised(raise: RaisedLogLevel): Promise<void> {
    await record({
      eventType: InstanceHealthLogEventType.LogLevelRaised,
      message: `${whoDid(raise.raisedByUserId)} raised ${describe(raise)} until ${raise.until}. It goes back to LOG_LEVEL by itself then.`,
      metadata: metadataOf(raise),
    });
  }

  public static async recordEnded(data: {
    raise: RaisedLogLevel;
    endedByUserId: string | null | undefined;
  }): Promise<void> {
    try {
      await claimGoingBack(data.raise);
    } catch (err) {
      // Valkey unreachable: the early end is recorded all the same.
      logger.debug(
        "Could not claim the raised log level's end in Valkey, so it may be recorded as run out as well.",
      );
      logger.debug(err);
    }

    await record({
      eventType: InstanceHealthLogEventType.LogLevelRaiseEnded,
      message: `${whoDid(data.endedByUserId)} ended the raise of ${describe(data.raise)} before ${data.raise.until}: back to LOG_LEVEL.`,
      metadata: metadataOf(data.raise, {
        endedByUserId: data.endedByUserId || null,
      }),
      completedAt: new Date(),
    });
  }

  /*
   * A raise whose time ran out, as a process saw it go: recorded by the
   * first process to claim it, and by no other - nor when it was ended early.
   */
  public static async recordRanOut(raise: RaisedLogLevel): Promise<void> {
    const claimed: boolean = await claimGoingBack(raise);

    if (!claimed) {
      return;
    }

    await record({
      eventType: InstanceHealthLogEventType.LogLevelRaiseRanOut,
      message: `The raise of ${describe(raise)} ran out at ${raise.until}: back to LOG_LEVEL.`,
      metadata: metadataOf(raise),
      completedAt: new Date(raise.until),
    });
  }
}
