import ServerAlertReachUtil, {
  ServerAlertReachWay,
} from "../../../Types/ServerSending/ServerAlertReach";
import ServerAlertsAnswerUtil from "../../../Types/ServerSending/ServerAlertsAnswer";
import {
  ServerAlertChannel,
  ServerAlertCondition,
  ServerAlertSubject,
  isServerAlertPushOnByDefault,
} from "../../../Types/ServerSending/ServerAlerts";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT THE OUTAGE NOTIFICATIONS CARD READS IS READ STRICTLY (#12787,
 * #12788): an answer of an older server, a broken one or none says nothing.
 * What it leaves out reaches nobody and took nothing. What the server of
 * this release answers is in RustOutageNotifications.test.ts.
 */

const NOT_ONES: ReadonlyArray<unknown> = [null, undefined, "reach", 3, true];

const NOBODY: ServerAlertReachWay = {
  isOn: false,
  canSend: false,
  reaches: false,
};

describe("whom outage notifications reach", () => {
  test.each([...NOT_ONES, []])("%p could not be read", (value: unknown) => {
    expect(ServerAlertReachUtil.parse(value)).toBeNull();
    expect(ServerAlertsAnswerUtil.parseAnswer({ reach: value })).toEqual({
      reach: null,
      told: null,
    });
    expect(ServerAlertsAnswerUtil.parseAnswer(value)).toEqual({
      reach: null,
      told: null,
    });
  });

  test("a way it does not name, or says otherwise than yes or no, reaches nobody", () => {
    expect(
      ServerAlertReachUtil.parse({
        push: { isOn: 1, reaches: "yes" },
        sms: "on",
        masterAdminsEmail: null,
        reachesWhenEmailFails: "true",
      }),
    ).toEqual({
      push: {
        ...NOBODY,
        devices: 0,
        masterAdminsWithDevices: 0,
        masterAdmins: 0,
      },
      sms: NOBODY,
      adminNotificationEmail: NOBODY,
      masterAdminsEmail: { ...NOBODY, masterAdmins: 0 },
      reachesWhenEmailFails: false,
    });
  });

  test.each([
    [2, 2],
    [2.9, 2],
    [0, 0],
    [-3, 0],
    [NaN, 0],
    ["2", 0],
    [null, 0],
  ])("a count of %p is %p", (sent: unknown, read: number) => {
    expect(
      ServerAlertReachUtil.parse({ push: { devices: sent } })!.push.devices,
    ).toBe(read);
  });
});

describe("what each subject last told", () => {
  test.each([...NOT_ONES, { rows: [] }])(
    "%p is no list: the card then lists nothing",
    (value: unknown) => {
      expect(ServerAlertsAnswerUtil.parseTold(value)).toBeNull();
    },
  );

  test("a row of a subject this page does not know is left out, and so is a way", () => {
    expect(
      ServerAlertsAnswerUtil.parseTold([
        null,
        "email",
        [],
        { subject: "fax", told: "failing", toldAt: null, channels: [] },
        {
          subject: ServerAlertSubject.Backups,
          told: ServerAlertCondition.Failing,
          toldAt: "2026-12-18T09:00:00.000Z",
          channels: [ServerAlertChannel.SMS, "pigeon", 1],
        },
        { subject: ServerAlertSubject.Email, channels: "sms" },
      ]),
    ).toEqual([
      {
        subject: ServerAlertSubject.Backups,
        told: ServerAlertCondition.Failing,
        toldAt: "2026-12-18T09:00:00.000Z",
        channels: [ServerAlertChannel.SMS],
      },
      {
        subject: ServerAlertSubject.Email,
        told: null,
        toldAt: null,
        channels: [],
      },
    ]);
  });

  test.each([
    ["failing", "not a time"],
    ["failing", null],
    ["behind", "2026-12-18T09:00:00.000Z"],
    [null, "2026-12-18T09:00:00.000Z"],
  ])(
    "%p at %p was not told: a time alone says nothing",
    (told: string | null, toldAt: string | null) => {
      expect(
        ServerAlertsAnswerUtil.parseTold([
          { subject: ServerAlertSubject.Backups, told: told, toldAt: toldAt },
        ]),
      ).toEqual([
        {
          subject: ServerAlertSubject.Backups,
          told: null,
          toldAt: null,
          channels: [],
        },
      ]);
    },
  );
});

describe("a test's results", () => {
  test("each way it knows, whether it took it, and why not in at most 500 characters", () => {
    expect(
      ServerAlertsAnswerUtil.parseTestAnswer({
        results: [
          { channel: ServerAlertChannel.Push, took: true, said: null },
          {
            channel: ServerAlertChannel.SMS,
            took: false,
            said: `  ${"x".repeat(600)}  `,
          },
          { channel: "fax", took: true, said: null },
          { channel: ServerAlertChannel.Email, took: "yes", said: "  " },
          null,
          "push",
        ],
      }).results,
    ).toEqual([
      { channel: ServerAlertChannel.Push, took: true, said: null },
      { channel: ServerAlertChannel.SMS, took: false, said: "x".repeat(500) },
      { channel: ServerAlertChannel.Email, took: false, said: null },
    ]);
  });

  test.each([...NOT_ONES, [], { results: "all" }])(
    "%p holds none",
    (value: unknown) => {
      expect(ServerAlertsAnswerUtil.parseTestAnswer(value)).toEqual({
        results: [],
      });
    },
  );
});

test("push is on until a master admin says otherwise, but on OneUptime Cloud", () => {
  expect(isServerAlertPushOnByDefault(false)).toBe(true);
  expect(isServerAlertPushOnByDefault(true)).toBe(false);
});
