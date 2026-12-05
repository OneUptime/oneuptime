import CallLogService from "../Services/CallLogService";
import SmsLogService from "../Services/SmsLogService";
import Query from "../Types/Database/Query";
import QueryHelper from "../Types/Database/QueryHelper";
import logger from "./Logger";
import TwilioCallbackHealth from "./TwilioCallbackHealth";
import CallLog from "../../Models/DatabaseModels/CallLog";
import SmsLog from "../../Models/DatabaseModels/SmsLog";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import CallStatus from "../../Types/Call/CallStatus";
import OneUptimeDate from "../../Types/Date";
import {
  InstallationHealthTwilioCallbacks,
  NO_CALLBACK_AFTER_MS,
  TWILIO_CALLBACKS_WINDOW_MS,
  TwilioCallbackKindReading,
  TwilioCallbacksUnanswered,
} from "../../Types/InstallationHealth/TwilioCallbacks";
import SmsStatus from "../../Types/SmsStatus";

/*
 * WHAT ONEUPTIME HEALTH READS OF TWILIO'S CALLBACKS (#12940).
 *
 * The refusals every App server counted in Valkey (TwilioCallbackHealth),
 * and, from the SMS and call logs, whether the callbacks arrive at all: an
 * SMS sent through Twilio with a status callback asked for is written
 * Sending, and a call Calling, until Twilio's callback says how it went -
 * so those of the last day still there NO_CALLBACK_AFTER_MS on never got
 * theirs. The newest SMS or call of the last day that did get its status
 * says when callbacks last arrived. Only a log with a statusCallbackToken
 * asked for one: a gateway's, or a message sent while HOST was not set,
 * asked for none.
 *
 * Types/InstallationHealth/TwilioCallbacks says what OneUptime Health makes
 * of it. A part that cannot be read is null, never "none".
 */

// The statuses only a status callback writes over Sending.
const SMS_STATUSES_A_CALLBACK_WRITES: Array<SmsStatus> = [
  SmsStatus.Sent,
  SmsStatus.Delivered,
  SmsStatus.Undelivered,
  SmsStatus.Failed,
];

/*
 * The statuses only a callback writes over Calling: how the call ended, or
 * that voicemail answered. Error is left out, as a call that could not be
 * placed is written Error too.
 */
const CALL_STATUSES_A_CALLBACK_WRITES: Array<CallStatus> = [
  CallStatus.Success,
  CallStatus.MissedCall,
  CallStatus.Busy,
  CallStatus.Voicemail,
];

interface TwilioCallbackLogs {
  unanswered: TwilioCallbacksUnanswered;
  isOnCallCallsInUse: boolean;
}

const newestOf: (dates: Array<Date | undefined | null>) => string | null = (
  dates: Array<Date | undefined | null>,
): string | null => {
  let newest: number | null = null;

  for (const date of dates) {
    const time: number = date ? new Date(date).getTime() : Number.NaN;

    if (!Number.isNaN(time) && (newest === null || time > newest)) {
      newest = time;
    }
  }

  return newest === null ? null : new Date(newest).toISOString();
};

/*
 * The SMS and calls of the last day still waiting for their status, and
 * whether on-call calls go out through Twilio. Throws when the logs cannot
 * be read.
 */
export async function readTwilioCallbackLogs(
  now: Date,
): Promise<TwilioCallbackLogs> {
  const dayAgo: Date = new Date(now.getTime() - TWILIO_CALLBACKS_WINDOW_MS);
  const waitedFrom: Date = new Date(now.getTime() - NO_CALLBACK_AFTER_MS);

  // Each query its own: a query helper's parameters are named once.
  const smsWaiting: () => Query<SmsLog> = (): Query<SmsLog> => {
    return {
      status: SmsStatus.Sending,
      statusCallbackToken: QueryHelper.notNull(),
      createdAt: QueryHelper.inBetween(dayAgo, waitedFrom),
    };
  };
  const callsWaiting: () => Query<CallLog> = (): Query<CallLog> => {
    return {
      status: CallStatus.Calling,
      statusCallbackToken: QueryHelper.notNull(),
      createdAt: QueryHelper.inBetween(dayAgo, waitedFrom),
    };
  };

  const [
    sms,
    calls,
    newestSmsWaiting,
    newestCallWaiting,
    newestSmsAnswered,
    newestCallAnswered,
    onCallCall,
  ] = await Promise.all([
    SmsLogService.countBy({
      query: smsWaiting(),
      props: { isRoot: true },
    }),
    CallLogService.countBy({
      query: callsWaiting(),
      props: { isRoot: true },
    }),
    SmsLogService.findOneBy({
      query: smsWaiting(),
      select: { createdAt: true },
      sort: { createdAt: SortOrder.Descending },
      props: { isRoot: true },
    }),
    CallLogService.findOneBy({
      query: callsWaiting(),
      select: { createdAt: true },
      sort: { createdAt: SortOrder.Descending },
      props: { isRoot: true },
    }),
    SmsLogService.findOneBy({
      query: {
        status: QueryHelper.any(SMS_STATUSES_A_CALLBACK_WRITES),
        statusCallbackToken: QueryHelper.notNull(),
        createdAt: QueryHelper.inBetween(dayAgo, now),
      },
      select: { createdAt: true },
      sort: { createdAt: SortOrder.Descending },
      props: { isRoot: true },
    }),
    CallLogService.findOneBy({
      query: {
        status: QueryHelper.any(CALL_STATUSES_A_CALLBACK_WRITES),
        statusCallbackToken: QueryHelper.notNull(),
        createdAt: QueryHelper.inBetween(dayAgo, now),
      },
      select: { createdAt: true },
      sort: { createdAt: SortOrder.Descending },
      props: { isRoot: true },
    }),
    // An on-call call placed through Twilio in the last day.
    CallLogService.findOneBy({
      query: {
        userOnCallLogTimelineId: QueryHelper.notNull(),
        statusCallbackToken: QueryHelper.notNull(),
        createdAt: QueryHelper.inBetween(dayAgo, now),
      },
      select: { _id: true },
      props: { isRoot: true },
    }),
  ]);

  const waiting: Array<SmsLog | CallLog | null> = [
    newestSmsWaiting,
    newestCallWaiting,
  ];
  const answered: Array<SmsLog | CallLog | null> = [
    newestSmsAnswered,
    newestCallAnswered,
  ];

  return {
    unanswered: {
      sms: sms.toNumber(),
      calls: calls.toNumber(),
      newestUnansweredAt: newestOf(
        waiting.map((log: SmsLog | CallLog | null): Date | undefined => {
          return log?.createdAt;
        }),
      ),
      newestAnsweredAt: newestOf(
        answered.map((log: SmsLog | CallLog | null): Date | undefined => {
          return log?.createdAt;
        }),
      ),
    },
    isOnCallCallsInUse: Boolean(onCallCall),
  };
}

/*
 * Everything OneUptime Health reads of Twilio's callbacks. Never throws: a
 * part that cannot be read is null.
 */
export async function readTwilioCallbacks(data?: {
  now?: Date | undefined;
}): Promise<InstallationHealthTwilioCallbacks> {
  const now: Date = data?.now || OneUptimeDate.getCurrentDate();

  const [kinds, logs] = await Promise.all([
    TwilioCallbackHealth.read().catch(
      (): Array<TwilioCallbackKindReading> | null => {
        return null;
      },
    ),
    readTwilioCallbackLogs(now).catch(
      (err: unknown): TwilioCallbackLogs | null => {
        logger.error(
          "OneUptime Health could not read the SMS and calls waiting for Twilio's callbacks.",
        );
        logger.error(err);
        return null;
      },
    ),
  ]);

  return {
    kinds: kinds,
    unanswered: logs ? logs.unanswered : null,
    isOnCallCallsInUse: logs ? logs.isOnCallCallsInUse : false,
    readAt: now.toISOString(),
  };
}
