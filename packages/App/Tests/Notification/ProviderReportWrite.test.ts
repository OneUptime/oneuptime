import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import CallLogService from "Common/Server/Services/CallLogService";
import SmsLogService from "Common/Server/Services/SmsLogService";
import logger from "Common/Server/Utils/Logger";
import SmsLog from "Common/Models/DatabaseModels/SmsLog";
import CallLog from "Common/Models/DatabaseModels/CallLog";
import { NotificationDeliveryStatus } from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import CallStatus from "Common/Types/Call/CallStatus";
import ObjectID from "Common/Types/ObjectID";
import SmsStatus from "Common/Types/SmsStatus";
import {
  isStaleSmsReport,
  MAX_PROVIDER_REPORT_WRITE_ATTEMPTS,
  writeCallProviderReport,
  writeSmsProviderReport,
} from "../../FeatureSet/Notification/Utils/ProviderReportWrite";
import MessageLogRow from "./Fixtures/MessageLogRow";

/*
 * A PROVIDER'S REPORT OF AN SMS OR A CALL, WRITTEN ON ITS LOG, AND THE FINAL
 * STATUS IT COUNTS (#13497).
 *
 * Every provider but Twilio and Meta writes what it reports on the
 * message's log through ProviderReportWrite, and counts the final status it
 * says (notification.delivery.count, and the ledger OneUptime Health >
 * Delivery reads). Only the report whose write moved the log into its final
 * status is counted: a report sent again, one whose write lost to another
 * report's, or one older than the log counts nothing. These hold it to a
 * log kept in memory, which lands a write only while the log still holds
 * what the write expects, as Postgres does (MessageLogRow).
 */

const PLACED: string =
  "Accepted by Telnyx TeXML. Call ID: v3:placed-call-000001";
const ANSWERED: string = "Telnyx reported call status: Success.";
const RANG_OUT: string = "Telnyx reported call status: Missed Call.";

function smsLogOf(row: MessageLogRow): SmsLog {
  const log: SmsLog = new SmsLog();
  log.id = row.id;
  log.status = row.columns.status as SmsStatus;

  return log;
}

function callLogOf(row: MessageLogRow): CallLog {
  const log: CallLog = new CallLog();
  log.id = row.id;
  log.status = row.columns.status as CallStatus;

  if (row.columns.statusMessage) {
    log.statusMessage = row.columns.statusMessage;
  }

  return log;
}

async function reportSms(
  row: MessageLogRow,
  status: SmsStatus,
  read: SmsLog = smsLogOf(row),
): Promise<NotificationDeliveryStatus | null> {
  return await writeSmsProviderReport({
    smsLog: read,
    status: status,
    statusMessage: `Telnyx reported SMS status: ${status}.`,
  });
}

async function reportCall(
  row: MessageLogRow,
  outcome: {
    callStatus: CallStatus;
    statusMessage: string;
    deliveryStatus: NotificationDeliveryStatus;
  },
  read: CallLog = callLogOf(row),
): Promise<NotificationDeliveryStatus | null> {
  return await writeCallProviderReport({
    callLog: read,
    callStatus: outcome.callStatus,
    statusMessage: outcome.statusMessage,
    deliveryStatus: outcome.deliveryStatus,
  });
}

const ANSWERED_OUTCOME: {
  callStatus: CallStatus;
  statusMessage: string;
  deliveryStatus: NotificationDeliveryStatus;
} = {
  callStatus: CallStatus.Success,
  statusMessage: ANSWERED,
  deliveryStatus: NotificationDeliveryStatus.Answered,
};

const RANG_OUT_OUTCOME: {
  callStatus: CallStatus;
  statusMessage: string;
  deliveryStatus: NotificationDeliveryStatus;
} = {
  callStatus: CallStatus.MissedCall,
  statusMessage: RANG_OUT,
  deliveryStatus: NotificationDeliveryStatus.NotAnswered,
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("an SMS's report", () => {
  test.each([
    [SmsStatus.Delivered, NotificationDeliveryStatus.Delivered],
    [SmsStatus.Undelivered, NotificationDeliveryStatus.Undelivered],
    [SmsStatus.Failed, NotificationDeliveryStatus.Failed],
  ])(
    "that moves the log into %s counts it",
    async (status: SmsStatus, counted: NotificationDeliveryStatus) => {
      const row: MessageLogRow = new MessageLogRow({ status: SmsStatus.Sent });
      row.standIn(SmsLogService);

      expect(await reportSms(row, status)).toBe(counted);
      expect(row.columns.status).toBe(status);
      expect(row.columns.statusMessage).toBe(
        `Telnyx reported SMS status: ${status}.`,
      );
    },
  );

  test("that is not final yet is written, and counts nothing", async () => {
    const row: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sending,
    });
    row.standIn(SmsLogService);

    expect(await reportSms(row, SmsStatus.Sent)).toBeNull();
    expect(row.columns.status).toBe(SmsStatus.Sent);
  });

  test("sent again counts once: the second finds the log final already", async () => {
    const row: MessageLogRow = new MessageLogRow({ status: SmsStatus.Sent });
    row.standIn(SmsLogService);

    const counted: Array<NotificationDeliveryStatus | null> = [
      await reportSms(row, SmsStatus.Delivered),
      await reportSms(row, SmsStatus.Delivered),
      await reportSms(row, SmsStatus.Delivered),
    ];

    expect(counted).toEqual([NotificationDeliveryStatus.Delivered, null, null]);
    expect(row.columns.status).toBe(SmsStatus.Delivered);
  });

  test("another final status after the first is written, and counts nothing", async () => {
    const row: MessageLogRow = new MessageLogRow({ status: SmsStatus.Sent });
    row.standIn(SmsLogService);

    expect(await reportSms(row, SmsStatus.Delivered)).toBe(
      NotificationDeliveryStatus.Delivered,
    );
    expect(await reportSms(row, SmsStatus.Undelivered)).toBeNull();
  });

  test("whose write lost to the same final status counts nothing: the one that won counted it", async () => {
    const row: MessageLogRow = new MessageLogRow({ status: SmsStatus.Sent });
    row.standIn(SmsLogService);

    // Read at Sent; the same report, sent twice at once, wrote first.
    const read: SmsLog = smsLogOf(row);
    row.landFirst({ status: SmsStatus.Delivered });

    expect(await reportSms(row, SmsStatus.Delivered, read)).toBeNull();
    expect(row.columns.status).toBe(SmsStatus.Delivered);
  });

  test("whose write lost to another final status counts nothing: the message was counted as the other ended it", async () => {
    const row: MessageLogRow = new MessageLogRow({ status: SmsStatus.Sent });
    row.standIn(SmsLogService);

    const read: SmsLog = smsLogOf(row);
    row.landFirst({ status: SmsStatus.Undelivered });

    expect(await reportSms(row, SmsStatus.Delivered, read)).toBeNull();
  });

  test("whose write lost to a status still on the way is written over it, and counted: sent and delivered together", async () => {
    const row: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sending,
    });
    row.standIn(SmsLogService);

    // Read at Sending; "sent" landed first.
    const read: SmsLog = smsLogOf(row);
    row.landFirst({ status: SmsStatus.Sent });

    expect(await reportSms(row, SmsStatus.Delivered, read)).toBe(
      NotificationDeliveryStatus.Delivered,
    );
    expect(row.columns.status).toBe(SmsStatus.Delivered);
  });

  test("older than the log is left: a status still on the way after the SMS ended", async () => {
    const row: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Delivered,
    });
    row.standIn(SmsLogService);

    expect(await reportSms(row, SmsStatus.Sent)).toBeNull();
    expect(row.columns.status).toBe(SmsStatus.Delivered);
    expect(row.writes).toEqual([]);
  });

  test("that lost to a final status, and is older than it now, is left", async () => {
    const row: MessageLogRow = new MessageLogRow({
      status: SmsStatus.Sending,
    });
    row.standIn(SmsLogService);

    const read: SmsLog = smsLogOf(row);
    row.landFirst({ status: SmsStatus.Delivered });

    expect(await reportSms(row, SmsStatus.Sent, read)).toBeNull();
    expect(row.columns.status).toBe(SmsStatus.Delivered);
  });

  test("on a log with no status yet expects none still, and counts the final status it moves it into", async () => {
    const row: MessageLogRow = new MessageLogRow({});
    row.standIn(SmsLogService);

    expect(await reportSms(row, SmsStatus.Failed)).toBe(
      NotificationDeliveryStatus.Failed,
    );
    expect(
      SmsLogService.compareAndSetColumnsByIdWithoutHooks,
    ).toHaveBeenCalledWith(
      expect.objectContaining({ expectedData: { status: null } }),
    );
  });

  test("writes the provider's error code only when it gave one", async () => {
    const row: MessageLogRow = new MessageLogRow({ status: SmsStatus.Sent });
    row.standIn(SmsLogService);

    await writeSmsProviderReport({
      smsLog: smsLogOf(row),
      status: SmsStatus.Undelivered,
      statusMessage: "Vonage reported SMS status: rejected (code 6).",
      errorCode: "6",
    });
    await writeSmsProviderReport({
      smsLog: smsLogOf(row),
      status: SmsStatus.Undelivered,
      statusMessage: "Vonage reported SMS status: rejected.",
    });

    expect(row.writes).toEqual([
      {
        status: SmsStatus.Undelivered,
        statusMessage: "Vonage reported SMS status: rejected (code 6).",
        errorCode: "6",
      },
      {
        status: SmsStatus.Undelivered,
        statusMessage: "Vonage reported SMS status: rejected.",
      },
    ]);
  });

  test("on a log that keeps changing is tried a few times, then given up: nothing counted", async () => {
    const row: MessageLogRow = new MessageLogRow({ status: SmsStatus.Sent });
    row.standIn(SmsLogService);

    const write: SpyInstance<
      typeof SmsLogService.compareAndSetColumnsByIdWithoutHooks
    > = jest
      .spyOn(SmsLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(false);
    const warn: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation((): void => {});

    expect(await reportSms(row, SmsStatus.Delivered)).toBeNull();
    expect(write).toHaveBeenCalledTimes(MAX_PROVIDER_REPORT_WRITE_ATTEMPTS);
    // Read again before each try but the first.
    expect(SmsLogService.findOneById).toHaveBeenCalledTimes(
      MAX_PROVIDER_REPORT_WRITE_ATTEMPTS - 1,
    );
    expect(warn).toHaveBeenCalledWith(
      expect.stringContaining(`SMS log ${row.id.toString()}`),
    );
  });

  test("on a log deleted meanwhile counts nothing", async () => {
    const row: MessageLogRow = new MessageLogRow({ status: SmsStatus.Sent });
    row.standIn(SmsLogService);
    row.landFirst({ status: SmsStatus.Undelivered });
    jest.spyOn(SmsLogService, "findOneById").mockResolvedValue(null);

    expect(await reportSms(row, SmsStatus.Delivered)).toBeNull();
  });

  test("is older than the log only when it is not final and the log is", () => {
    const final: Array<SmsStatus> = [
      SmsStatus.Delivered,
      SmsStatus.Undelivered,
      SmsStatus.Failed,
    ];

    for (const current of Object.values(SmsStatus)) {
      for (const next of Object.values(SmsStatus)) {
        expect({
          current,
          next,
          stale: isStaleSmsReport({ current, next }),
        }).toEqual({
          current,
          next,
          stale: final.includes(current) && !final.includes(next),
        });
      }
    }

    expect(isStaleSmsReport({ current: null, next: SmsStatus.Sent })).toBe(
      false,
    );
  });
});

describe("a call's report", () => {
  test.each([
    ["placed and calling", CallStatus.Calling],
    ["placed, as Success", CallStatus.Success],
  ])(
    "over a log %s: written, and counted",
    async (_name: string, status: CallStatus) => {
      const row: MessageLogRow = new MessageLogRow({
        status: status,
        statusMessage: PLACED,
      });
      row.standIn(CallLogService);

      expect(await reportCall(row, RANG_OUT_OUTCOME)).toBe(
        NotificationDeliveryStatus.NotAnswered,
      );
      expect(row.columns).toEqual(
        expect.objectContaining({
          status: CallStatus.MissedCall,
          statusMessage: RANG_OUT,
        }),
      );
    },
  );

  test("of an answered call over the log it was placed with: counted, though the log said Success already", async () => {
    const row: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage: PLACED,
    });
    row.standIn(CallLogService);

    expect(await reportCall(row, ANSWERED_OUTCOME)).toBe(
      NotificationDeliveryStatus.Answered,
    );
    expect(row.columns.statusMessage).toBe(ANSWERED);
  });

  test("sent again counts once: the log says its outcome already, and is not written again", async () => {
    const row: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage: PLACED,
    });
    row.standIn(CallLogService);

    const counted: Array<NotificationDeliveryStatus | null> = [
      await reportCall(row, ANSWERED_OUTCOME),
      await reportCall(row, ANSWERED_OUTCOME),
      await reportCall(row, ANSWERED_OUTCOME),
    ];

    expect(counted).toEqual([NotificationDeliveryStatus.Answered, null, null]);
    expect(row.writes).toHaveLength(1);
  });

  test.each([
    CallStatus.MissedCall,
    CallStatus.Busy,
    CallStatus.Voicemail,
    CallStatus.Error,
  ])(
    "over a log that ended otherwise (%s): left, and nothing counted",
    async (status: CallStatus) => {
      const row: MessageLogRow = new MessageLogRow({
        status: status,
        statusMessage: "Ended.",
      });
      row.standIn(CallLogService);

      expect(await reportCall(row, ANSWERED_OUTCOME)).toBeNull();
      expect(row.writes).toEqual([]);
    },
  );

  test.each([
    ["answered", ANSWERED_OUTCOME],
    ["rang out", RANG_OUT_OUTCOME],
  ])(
    "sent twice at once counts once (%s): the copy whose write lost reads the log again, and finds its outcome there",
    async (
      _name: string,
      outcome: {
        callStatus: CallStatus;
        statusMessage: string;
        deliveryStatus: NotificationDeliveryStatus;
      },
    ) => {
      const row: MessageLogRow = new MessageLogRow({
        status: CallStatus.Success,
        statusMessage: PLACED,
      });
      row.standIn(CallLogService);

      // Read as placed; the other copy wrote first.
      const read: CallLog = callLogOf(row);
      row.landFirst({
        status: outcome.callStatus,
        statusMessage: outcome.statusMessage,
      });

      expect(await reportCall(row, outcome, read)).toBeNull();
      expect(row.writes).toHaveLength(1);
      expect(CallLogService.findOneById).toHaveBeenCalledTimes(1);
    },
  );

  test("whose write lost to another outcome counts nothing, and leaves the other", async () => {
    const row: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage: PLACED,
    });
    row.standIn(CallLogService);

    const read: CallLog = callLogOf(row);
    row.landFirst({ status: CallStatus.Busy, statusMessage: "Busy." });

    expect(await reportCall(row, ANSWERED_OUTCOME, read)).toBeNull();
    expect(row.columns.status).toBe(CallStatus.Busy);
  });

  test("is held to the log's message as well as its status, as read", async () => {
    const row: MessageLogRow = new MessageLogRow({
      status: CallStatus.Success,
      statusMessage: PLACED,
    });
    row.standIn(CallLogService);

    await writeCallProviderReport({
      callLog: callLogOf(row),
      callStatus: CallStatus.Busy,
      statusMessage: "Gateway reported call status: Busy.",
      errorCode: "486",
      deliveryStatus: NotificationDeliveryStatus.NotAnswered,
    });

    expect(
      CallLogService.compareAndSetColumnsByIdWithoutHooks,
    ).toHaveBeenCalledWith({
      id: row.id,
      data: {
        status: CallStatus.Busy,
        statusMessage: "Gateway reported call status: Busy.",
        errorCode: "486",
      },
      expectedData: {
        status: CallStatus.Success,
        statusMessage: PLACED,
      },
    });
  });

  test("over a log with no message yet expects none still", async () => {
    const row: MessageLogRow = new MessageLogRow({
      status: CallStatus.Calling,
    });
    row.standIn(CallLogService);

    expect(await reportCall(row, ANSWERED_OUTCOME)).toBe(
      NotificationDeliveryStatus.Answered,
    );
    expect(
      CallLogService.compareAndSetColumnsByIdWithoutHooks,
    ).toHaveBeenCalledWith(
      expect.objectContaining({
        expectedData: { status: CallStatus.Calling, statusMessage: null },
      }),
    );
  });

  test("on a log that keeps changing is tried a few times, then given up: nothing counted", async () => {
    const row: MessageLogRow = new MessageLogRow({
      status: CallStatus.Calling,
      statusMessage: PLACED,
    });
    row.standIn(CallLogService);

    const write: SpyInstance<
      typeof CallLogService.compareAndSetColumnsByIdWithoutHooks
    > = jest
      .spyOn(CallLogService, "compareAndSetColumnsByIdWithoutHooks")
      .mockResolvedValue(false);
    const warn: SpyInstance<typeof logger.warn> = jest
      .spyOn(logger, "warn")
      .mockImplementation((): void => {});

    expect(await reportCall(row, RANG_OUT_OUTCOME)).toBeNull();
    expect(write).toHaveBeenCalledTimes(MAX_PROVIDER_REPORT_WRITE_ATTEMPTS);
    expect(CallLogService.findOneById).toHaveBeenCalledTimes(
      MAX_PROVIDER_REPORT_WRITE_ATTEMPTS - 1,
    );
    expect(warn).toHaveBeenCalledWith(
      expect.stringContaining(`call log ${row.id.toString()}`),
    );
  });

  test("on a log deleted meanwhile counts nothing", async () => {
    const row: MessageLogRow = new MessageLogRow({
      status: CallStatus.Calling,
      statusMessage: PLACED,
    });
    row.standIn(CallLogService);
    row.landFirst({ status: CallStatus.Calling, statusMessage: "Ringing." });
    jest.spyOn(CallLogService, "findOneById").mockResolvedValue(null);

    expect(await reportCall(row, RANG_OUT_OUTCOME)).toBeNull();
  });

  test("names the log by its id", async () => {
    const id: ObjectID = ObjectID.generate();
    const row: MessageLogRow = new MessageLogRow(
      { status: CallStatus.Calling, statusMessage: PLACED },
      id,
    );
    row.standIn(CallLogService);

    await reportCall(row, RANG_OUT_OUTCOME);

    expect(
      CallLogService.compareAndSetColumnsByIdWithoutHooks,
    ).toHaveBeenCalledWith(expect.objectContaining({ id: id }));
  });
});
