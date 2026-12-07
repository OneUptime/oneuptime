import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * ONE EMAIL FOR ONE CONDITION (#12788).
 *
 * Valkey's memory, PostgreSQL's connections and PostgreSQL's disk (#13091)
 * are emailed by the always-on capacity notifications and, where a master
 * admin turned them on, by the Enterprise Edition's own: whichever told the
 * master admins first speaks for both, until it clears. One that was itself
 * told elsewhere speaks for nothing, and anything that cannot be read tells
 * nothing elsewhere.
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

import InstanceHealthToldElsewhere, {
  TOLD_ELSEWHERE_KEY,
} from "../../../../Server/Utils/InstanceHealth/InstanceHealthToldElsewhere";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../../../Models/DatabaseModels/InstanceHealthLog";

function log(
  status: InstanceHealthLogStatus,
  isToldElsewhere: boolean = false,
): InstanceHealthLog {
  const row: InstanceHealthLog = new InstanceHealthLog();

  row.status = status;

  if (isToldElsewhere) {
    row.metadata = { [TOLD_ELSEWHERE_KEY]: true };
  }

  return row;
}

beforeEach(() => {
  latestLog.mockReset();
});

describe("InstanceHealthToldElsewhere", () => {
  test("pairs the capacity emails with the Enterprise Edition's for the same condition", () => {
    expect(
      InstanceHealthToldElsewhere.getPartner(
        InstanceHealthLogEventType.ValkeyCapacityNotification,
      ),
    ).toBe(InstanceHealthLogEventType.RedisMemoryNotification);
    expect(
      InstanceHealthToldElsewhere.getPartner(
        InstanceHealthLogEventType.RedisMemoryNotification,
      ),
    ).toBe(InstanceHealthLogEventType.ValkeyCapacityNotification);
    expect(
      InstanceHealthToldElsewhere.getPartner(
        InstanceHealthLogEventType.PostgresConnectionSaturationNotification,
      ),
    ).toBe(InstanceHealthLogEventType.PostgresConnectionCapacityNotification);
    expect(
      InstanceHealthToldElsewhere.getPartner(
        InstanceHealthLogEventType.QueueBacklogNotification,
      ),
    ).toBeNull();
  });

  /*
   * #13091: PostgreSQL's disk, watched by the capacity check since #12766
   * against the volume the install names, and by the Enterprise Edition's
   * storage notification against the limit typed on the PostgreSQL page.
   * One disk filling up is one email.
   */
  test("pairs PostgreSQL's disk capacity email with the Enterprise Edition's storage notification", async () => {
    expect(
      InstanceHealthToldElsewhere.getPartner(
        InstanceHealthLogEventType.PostgresDiskCapacityNotification,
      ),
    ).toBe(InstanceHealthLogEventType.PostgresStorageNotification);
    expect(
      InstanceHealthToldElsewhere.getPartner(
        InstanceHealthLogEventType.PostgresStorageNotification,
      ),
    ).toBe(InstanceHealthLogEventType.PostgresDiskCapacityNotification);

    latestLog.mockResolvedValue(
      log(InstanceHealthLogStatus.NotificationActive),
    );

    expect(
      await InstanceHealthToldElsewhere.isToldElsewhere(
        InstanceHealthLogEventType.PostgresStorageNotification,
      ),
    ).toBe(true);
    expect(latestLog).toHaveBeenCalledWith(
      InstanceHealthLogEventType.PostgresDiskCapacityNotification,
    );
  });

  test("is told elsewhere while the other one's email is out", async () => {
    latestLog.mockResolvedValue(
      log(InstanceHealthLogStatus.NotificationActive),
    );

    expect(
      await InstanceHealthToldElsewhere.isToldElsewhere(
        InstanceHealthLogEventType.RedisMemoryNotification,
      ),
    ).toBe(true);
    expect(latestLog).toHaveBeenCalledWith(
      InstanceHealthLogEventType.ValkeyCapacityNotification,
    );
  });

  test("not while the other one is resolved, failed, or itself told elsewhere", async () => {
    for (const row of [
      log(InstanceHealthLogStatus.Resolved),
      log(InstanceHealthLogStatus.Failed),
      log(InstanceHealthLogStatus.Running),
      log(InstanceHealthLogStatus.NotificationActive, true),
      null,
    ]) {
      latestLog.mockResolvedValue(row);

      expect(
        await InstanceHealthToldElsewhere.isToldElsewhere(
          InstanceHealthLogEventType.ValkeyCapacityNotification,
        ),
      ).toBe(false);
    }
  });

  test("a stream with no partner reads nothing; a read that fails tells it here", async () => {
    expect(
      await InstanceHealthToldElsewhere.isToldElsewhere(
        InstanceHealthLogEventType.ProbeBacklogNotification,
      ),
    ).toBe(false);
    expect(latestLog).not.toHaveBeenCalled();

    latestLog.mockRejectedValue(new Error("connection terminated"));

    expect(
      await InstanceHealthToldElsewhere.isToldElsewhere(
        InstanceHealthLogEventType.PostgresConnectionCapacityNotification,
      ),
    ).toBe(false);
  });
});
