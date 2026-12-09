import CallLog from "Common/Models/DatabaseModels/CallLog";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import CallLogService from "Common/Server/Services/CallLogService";
import SmsLogService from "Common/Server/Services/SmsLogService";
import logger from "Common/Server/Utils/Logger";
import NotificationDeliveryMetrics, {
  NotificationDeliveryStatus,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import CallStatus, {
  isCallStatusBeforeAnOutcome,
} from "Common/Types/Call/CallStatus";
import ObjectID from "Common/Types/ObjectID";
import SmsStatus from "Common/Types/SmsStatus";

/*
 * WHAT A PROVIDER REPORTS OF AN SMS OR A CALL, WRITTEN ON ITS LOG - AND THE
 * FINAL STATUS IT MOVED THE LOG INTO, COUNTED ONCE (#13497).
 *
 * Telnyx, Vonage, Plivo, Sinch, Azure Communication Services, AWS End User
 * Messaging, the SMS and call gateway and the SIP Voice Gateway report how
 * an SMS or a call went by calling back, and an SMPP server by a delivery
 * receipt. Each report is written on the message's own log in one
 * statement, only while the log still says what the report was read
 * against (compareAndSetColumnsByIdWithoutHooks). A provider sends a report
 * again when it was not answered in time, and several for one message -
 * "sent", then "delivered" - which can come together, and out of order.
 *
 * A message has one final status (notification.delivery.count, and the
 * ledger OneUptime Health > Delivery reads), counted by the report whose
 * write moved the log into it, as Twilio's and Meta's are:
 *
 *  - a write that lost - another report changed the log between the read
 *    and the write - reads the log again and decides again: a status older
 *    than the log's is left, and one that still moves the log on is written
 *    over what it says now, and counted if that ends the message;
 *  - a report that finds the message ended counts nothing: an SMS's log
 *    with its final status already, whether the same report comes again or
 *    another after it, and a call's log that says how the call ended, or
 *    says this very outcome - the provider sent its report again.
 *
 * Each says the final status to count, or null: the provider counts it with
 * its own channel, account and project.
 */

/*
 * How many times a report is written when the log keeps changing under it:
 * each try reads the log again, as Twilio's status callback does.
 */
export const MAX_PROVIDER_REPORT_WRITE_ATTEMPTS: number = 3;

/*
 * Whether an SMS status a provider reports is older than its log's: one
 * still on the way (Sent) after the SMS reached a final status.
 */
export function isStaleSmsReport(data: {
  current: SmsStatus | null | undefined;
  next: SmsStatus;
}): boolean {
  return Boolean(
    NotificationDeliveryMetrics.getDeliveryStatusOfSms(data.current) &&
      !NotificationDeliveryMetrics.getDeliveryStatusOfSms(data.next),
  );
}

/*
 * An SMS status a provider reported, written on the SMS's log while it
 * still says the status read - read again when another report changed it
 * first. The final status the write moved the log into, from one that was
 * not final: null when the report is not a final status, is older than the
 * log's, came after the log's final status (the same report sent again, or
 * another), or could not be written.
 */
export async function writeSmsProviderReport(data: {
  // The log as the report was read against: its id and status.
  smsLog: SmsLog;
  status: SmsStatus;
  statusMessage: string;
  errorCode?: string | undefined;
}): Promise<NotificationDeliveryStatus | null> {
  const id: ObjectID = data.smsLog.id!;
  let current: SmsStatus | undefined = data.smsLog.status;

  for (
    let attempt: number = 0;
    attempt < MAX_PROVIDER_REPORT_WRITE_ATTEMPTS;
    attempt++
  ) {
    if (attempt > 0) {
      const latest: SmsLog | null = await SmsLogService.findOneById({
        id: id,
        select: {
          _id: true,
          status: true,
        },
        props: {
          isRoot: true,
        },
      });

      // Gone meanwhile: deleted by retention.
      if (!latest) {
        return null;
      }

      current = latest.status;
    }

    if (isStaleSmsReport({ current: current, next: data.status })) {
      return null;
    }

    const isWritten: boolean =
      await SmsLogService.compareAndSetColumnsByIdWithoutHooks({
        id: id,
        data: {
          status: data.status,
          statusMessage: data.statusMessage,
          ...(data.errorCode ? { errorCode: data.errorCode } : {}),
        },
        expectedData: {
          // A log with no status yet is expected to have none still.
          status: (current ?? null) as SmsStatus,
        },
      });

    if (isWritten) {
      // Final now, from a status that was not: this report ended the SMS.
      return NotificationDeliveryMetrics.getDeliveryStatusOfSms(current)
        ? null
        : NotificationDeliveryMetrics.getDeliveryStatusOfSms(data.status);
    }
  }

  logger.warn(
    `A provider's report could not be written on SMS log ${id.toString()}: the log kept changing.`,
  );

  return null;
}

/*
 * How a call ended, as a provider reported it, written on the call's log
 * while the log still says the status and the message read - read again
 * when another report changed it first. Only over a log that is still
 * waiting to be told (CallStatus: placed, or answered, which a machine
 * answering may still move on), and never over one that says this very
 * outcome already: the provider sent its report again. A call's log says
 * Success both as it is placed and once it is answered, so it is the
 * message that tells a report sent again from one that moves the log on.
 * The final status the write ended the call with - `deliveryStatus` - or
 * null when nothing was written.
 */
export async function writeCallProviderReport(data: {
  // The log as the report was read against: its id, status and message.
  callLog: CallLog;
  callStatus: CallStatus;
  statusMessage: string;
  errorCode?: string | undefined;
  // How the call ended, for the delivery metrics.
  deliveryStatus: NotificationDeliveryStatus;
}): Promise<NotificationDeliveryStatus | null> {
  const id: ObjectID = data.callLog.id!;
  let status: CallStatus | undefined = data.callLog.status;
  let statusMessage: string | undefined = data.callLog.statusMessage;

  for (
    let attempt: number = 0;
    attempt < MAX_PROVIDER_REPORT_WRITE_ATTEMPTS;
    attempt++
  ) {
    if (attempt > 0) {
      const latest: CallLog | null = await CallLogService.findOneById({
        id: id,
        select: {
          _id: true,
          status: true,
          statusMessage: true,
        },
        props: {
          isRoot: true,
        },
      });

      // Gone meanwhile: deleted by retention.
      if (!latest) {
        return null;
      }

      status = latest.status;
      statusMessage = latest.statusMessage;
    }

    // It ended another way already: rang out, busy, failed, a machine answered.
    if (!isCallStatusBeforeAnOutcome(status)) {
      return null;
    }

    // The log says this outcome already: the provider sent its report again.
    if (status === data.callStatus && statusMessage === data.statusMessage) {
      return null;
    }

    const isWritten: boolean =
      await CallLogService.compareAndSetColumnsByIdWithoutHooks({
        id: id,
        data: {
          status: data.callStatus,
          statusMessage: data.statusMessage,
          ...(data.errorCode ? { errorCode: data.errorCode } : {}),
        },
        expectedData: {
          status: status as CallStatus,
          // A log with no message yet is expected to have none still.
          statusMessage: (statusMessage ?? null) as string,
        },
      });

    if (isWritten) {
      return data.deliveryStatus;
    }
  }

  logger.warn(
    `A provider's report could not be written on call log ${id.toString()}: the log kept changing.`,
  );

  return null;
}
