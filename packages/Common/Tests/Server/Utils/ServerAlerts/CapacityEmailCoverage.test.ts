import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * WHETHER A CAPACITY EMAIL ALREADY TOLD THE MASTER ADMINS (#12787).
 *
 * Valkey under memory pressure and PostgreSQL near its connection limit
 * are told by the capacity emails, which go to every master admin's own
 * address, and by Outage Notifications. Where the master admins' own email
 * carries an outage notification, it does not say again what a capacity
 * email says: one condition, one message to each address. A capacity
 * email speaks for a failing condition while its notification is out, and
 * for one over while it is out still or within the hour after it said so;
 * anything it cannot read speaks for nothing.
 */

const latestLog: Mock<(eventType: string) => Promise<unknown>> = jest.fn();

jest.mock(
  "../../../../Server/Utils/InstanceHealth/InstanceCapacityReader",
  () => {
    return {
      __esModule: true,
      getLatestInstanceHealthLog: (eventType: string): Promise<unknown> => {
        return latestLog(eventType);
      },
    };
  },
);

jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import CapacityEmailCoverage, {
  CAPACITY_RESOLVED_EMAIL_COVERS_MS,
  RESOLVED_EMAIL_DELIVERED_KEY,
} from "../../../../Server/Utils/ServerAlerts/CapacityEmailCoverage";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../../../Models/DatabaseModels/InstanceHealthLog";
import {
  ServerAlertCondition,
  ServerAlertSubject,
} from "../../../../Types/ServerSending/ServerAlerts";

const NOW: Date = new Date("2026-12-04T10:00:00.000Z");
const MINUTE: number = 60 * 1000;

function log(
  status: InstanceHealthLogStatus,
  data: { minutesAgo?: number; isEmailed?: boolean } = {},
): InstanceHealthLog {
  const row: InstanceHealthLog = new InstanceHealthLog();

  row.status = status;
  row.createdAt = new Date(NOW.getTime() - (data.minutesAgo ?? 5) * MINUTE);

  if (data.isEmailed !== undefined) {
    row.metadata = { [RESOLVED_EMAIL_DELIVERED_KEY]: data.isEmailed };
  }

  return row;
}

beforeEach(() => {
  latestLog.mockReset();
});

describe("what a capacity email speaks for", () => {
  test("a failing condition, while its notification is out", () => {
    expect(
      CapacityEmailCoverage.isToldBy({
        log: log(InstanceHealthLogStatus.NotificationActive),
        condition: ServerAlertCondition.Failing,
        now: NOW,
      }),
    ).toBe(true);

    for (const status of [
      InstanceHealthLogStatus.Running,
      InstanceHealthLogStatus.Failed,
      InstanceHealthLogStatus.Resolved,
    ]) {
      expect(
        CapacityEmailCoverage.isToldBy({
          log: log(status, { isEmailed: true }),
          condition: ServerAlertCondition.Failing,
          now: NOW,
        }),
      ).toBe(false);
    }
  });

  test("one that is over, within the hour after its email said so", () => {
    const over: (log: InstanceHealthLog) => boolean = (
      row: InstanceHealthLog,
    ): boolean => {
      return CapacityEmailCoverage.isToldBy({
        log: row,
        condition: ServerAlertCondition.Working,
        now: NOW,
      });
    };

    expect(
      over(log(InstanceHealthLogStatus.Resolved, { isEmailed: true })),
    ).toBe(true);
    // Resolved without an email, or too long ago: the master admins are told.
    expect(over(log(InstanceHealthLogStatus.Resolved))).toBe(false);
    expect(
      over(log(InstanceHealthLogStatus.Resolved, { isEmailed: false })),
    ).toBe(false);
    expect(
      over(
        log(InstanceHealthLogStatus.Resolved, {
          isEmailed: true,
          minutesAgo: CAPACITY_RESOLVED_EMAIL_COVERS_MS / MINUTE + 1,
        }),
      ),
    ).toBe(false);
  });

  test("nothing without a row", () => {
    expect(
      CapacityEmailCoverage.isToldBy({
        log: null,
        condition: ServerAlertCondition.Failing,
        now: NOW,
      }),
    ).toBe(false);
  });
});

describe("which outage notifications a capacity email speaks for", () => {
  test("Valkey and PostgreSQL connections, each from its own capacity stream", async () => {
    latestLog.mockResolvedValue(
      log(InstanceHealthLogStatus.NotificationActive),
    );

    for (const [subject, eventType] of [
      [
        ServerAlertSubject.ValkeyPressure,
        InstanceHealthLogEventType.ValkeyCapacityNotification,
      ],
      [
        ServerAlertSubject.PostgresConnections,
        InstanceHealthLogEventType.PostgresConnectionCapacityNotification,
      ],
    ] as Array<[ServerAlertSubject, InstanceHealthLogEventType]>) {
      latestLog.mockClear();

      expect(CapacityEmailCoverage.isCovered(subject)).toBe(true);
      expect(
        await CapacityEmailCoverage.isToldByCapacityEmail({
          subject: subject,
          condition: ServerAlertCondition.Failing,
          now: NOW,
        }),
      ).toBe(true);
      expect(latestLog).toHaveBeenCalledWith(eventType);
    }
  });

  test("nothing else, and nothing is read for it", async () => {
    for (const subject of [
      ServerAlertSubject.Email,
      ServerAlertSubject.GlobalProbesBehind,
      ServerAlertSubject.ClickhouseBackpressure,
    ]) {
      expect(CapacityEmailCoverage.isCovered(subject)).toBe(false);
      expect(
        await CapacityEmailCoverage.isToldByCapacityEmail({
          subject: subject,
          condition: ServerAlertCondition.Failing,
          now: NOW,
        }),
      ).toBe(false);
    }

    expect(latestLog).not.toHaveBeenCalled();
  });

  test("a read that fails speaks for nothing: the master admins are told", async () => {
    latestLog.mockRejectedValue(new Error("statement timeout"));

    expect(
      await CapacityEmailCoverage.isToldByCapacityEmail({
        subject: ServerAlertSubject.ValkeyPressure,
        condition: ServerAlertCondition.Failing,
        now: NOW,
      }),
    ).toBe(false);
  });
});
