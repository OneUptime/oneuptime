import ServerAlertsAnswerUtil, {
  ServerAlertToldRow,
} from "../../../Types/ServerSending/ServerAlertsAnswer";
import {
  ServerAlertChannel,
  ServerAlertCondition,
  ServerAlertSettings,
  ServerAlertSubject,
} from "../../../Types/ServerSending/ServerAlerts";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "../../../Types/ServerSending/ServerSendingStatus";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT EACH OUTAGE NOTIFICATION LAST TOLD, ON THE CARD (#12788).
 *
 * Every subject, in one list: when it last told master admins, what, and
 * where a message about it goes now. OneUptime Health's findings are told
 * finding by finding, so theirs is the last told of any.
 */

const answer: ServerSendingStatusAnswer = {
  channels: [
    ServerSendingChannel.Email,
    ServerSendingChannel.SMS,
    ServerSendingChannel.Call,
    ServerSendingChannel.Push,
  ].map((channel: ServerSendingChannel): ServerChannelStatus => {
    return {
      channel: channel,
      state: ServerSendingState.Working,
    } as ServerChannelStatus;
  }),
  globalProbes: null,
};

const SETTINGS: ServerAlertSettings = {
  smsNumber: "+15550100",
  isPushOn: true,
  adminNotificationEmail: "ops@example.test",
  isMasterAdminsFallbackOn: true,
};

function rowOf(
  rows: Array<ServerAlertToldRow>,
  subject: ServerAlertSubject,
): ServerAlertToldRow {
  return rows.find((row: ServerAlertToldRow): boolean => {
    return row.subject === subject;
  })!;
}

describe("what each outage notification last told", () => {
  const rows: Array<ServerAlertToldRow> = ServerAlertsAnswerUtil.getTold({
    serverAlertState: {
      [ServerAlertSubject.Email]: {
        told: ServerAlertCondition.Failing,
        toldAt: "2026-11-18T09:00:00.000Z",
        triedAt: "2026-11-18T09:00:00.000Z",
      },
      // Noted at the first look, never told.
      [ServerAlertSubject.Backups]: {
        told: ServerAlertCondition.Working,
        toldAt: null,
        triedAt: null,
      },
      findings: {
        "migration-failed": {
          told: ServerAlertCondition.Working,
          openedAt: "2026-11-17T09:00:00.000Z",
          since: "2026-11-17T09:00:00.000Z",
          toldAt: "2026-11-18T08:00:00.000Z",
          triedAt: "2026-11-18T08:00:00.000Z",
        },
        "tls-certificate-expiry": {
          told: ServerAlertCondition.Failing,
          openedAt: "2026-11-16T09:00:00.000Z",
          since: "2026-11-16T09:00:00.000Z",
          toldAt: "2026-11-16T09:10:00.000Z",
          triedAt: "2026-11-16T09:10:00.000Z",
        },
      },
    },
    answer: answer,
    settings: SETTINGS,
  });

  test("lists every subject, in order", () => {
    expect(
      rows.map((row: ServerAlertToldRow): ServerAlertSubject => {
        return row.subject;
      }),
    ).toEqual(Object.values(ServerAlertSubject));
  });

  test("says what was last told, and when; nothing for what was only noted", () => {
    expect(rowOf(rows, ServerAlertSubject.Email)).toEqual({
      subject: ServerAlertSubject.Email,
      told: ServerAlertCondition.Failing,
      toldAt: "2026-11-18T09:00:00.000Z",
      // Never by email, nor each master admin's own email.
      channels: [ServerAlertChannel.Push, ServerAlertChannel.SMS],
    });
    expect(rowOf(rows, ServerAlertSubject.Backups).told).toBeNull();
    expect(rowOf(rows, ServerAlertSubject.Backups).toldAt).toBeNull();
    expect(rowOf(rows, ServerAlertSubject.GlobalProbes).told).toBeNull();
  });

  test("the findings' row is the last told of any finding", () => {
    expect(rowOf(rows, ServerAlertSubject.HealthFindings)).toEqual({
      subject: ServerAlertSubject.HealthFindings,
      told: ServerAlertCondition.Working,
      toldAt: "2026-11-18T08:00:00.000Z",
      channels: [
        ServerAlertChannel.Push,
        ServerAlertChannel.SMS,
        ServerAlertChannel.Email,
        ServerAlertChannel.MasterAdmins,
      ],
    });
  });

  test("never through the channel a subject is about", () => {
    expect(rowOf(rows, ServerAlertSubject.SMS).channels).toEqual([
      ServerAlertChannel.Push,
      ServerAlertChannel.Email,
      ServerAlertChannel.MasterAdmins,
    ]);
    expect(rowOf(rows, ServerAlertSubject.Push).channels).toEqual([
      ServerAlertChannel.SMS,
      ServerAlertChannel.Email,
      ServerAlertChannel.MasterAdmins,
    ]);
  });

  test("survives the trip as JSON, and is read strictly", () => {
    expect(
      ServerAlertsAnswerUtil.parseAnswer(
        JSON.parse(JSON.stringify({ reach: null, told: rows })),
      ).told,
    ).toEqual(rows);

    expect(ServerAlertsAnswerUtil.parseTold(undefined)).toBeNull();
    expect(ServerAlertsAnswerUtil.parseTold({ rows: [] })).toBeNull();
    expect(
      ServerAlertsAnswerUtil.parseTold([
        null,
        { subject: "fax", told: "failing", toldAt: null, channels: [] },
        {
          subject: ServerAlertSubject.Backups,
          told: ServerAlertCondition.Failing,
          toldAt: "not a time",
          channels: [ServerAlertChannel.SMS, "pigeon"],
        },
      ]),
    ).toEqual([
      {
        subject: ServerAlertSubject.Backups,
        told: null,
        toldAt: null,
        channels: [ServerAlertChannel.SMS],
      },
    ]);
  });
});
