import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * WHERE THE SERVER'S BACKUPS STAND, FOR OUTAGE NOTIFICATIONS (#12788).
 *
 * Read as the server setup checklist's Backups step reads them, so the
 * step, OneUptime Health and the notification never disagree. The
 * Enterprise Edition's schedule is one of those reads (#13089): without
 * it, a scheduled backup that succeeded was done however old it was, so a
 * schedule that stopped - turned off, no longer licensed, or late - was
 * told to nobody while Server Setup said the backups were out of date. A
 * schedule that cannot be read answers nothing: backups are never said to
 * have stopped, or to work, on a read that failed.
 */

const readLastBackup: Mock<() => Promise<unknown>> = jest.fn();
const readSchedule: Mock<() => Promise<unknown>> = jest.fn();
let isEnterprise: boolean = true;

jest.mock("../../../../Server/Utils/ServerSetup/ServerSetupChecklist", () => {
  return {
    __esModule: true,
    default: {
      readLastBackup: (): Promise<unknown> => {
        return readLastBackup();
      },
    },
  };
});

jest.mock("../../../../Server/Utils/Backup/EnterpriseBackupSchedule", () => {
  return {
    __esModule: true,
    default: {
      read: (): Promise<unknown> => {
        return readSchedule();
      },
    },
  };
});

jest.mock("../../../../Server/Enterprise/EnterpriseEdition", () => {
  return {
    __esModule: true,
    default: {
      isLoaded: (): boolean => {
        return isEnterprise;
      },
    },
  };
});

import BackupsAlertReader from "../../../../Server/Utils/ServerAlerts/BackupsAlertReader";
import { BackupFrequency } from "../../../../Types/Backup/BackupSchedule";
import { ServerAlertBackupsSignal } from "../../../../Types/ServerSending/BackupAlerts";
import {
  ServerSetupBackupSchedule,
  ServerSetupBackupScheduleStop,
} from "../../../../Types/ServerSetup/ServerSetupBackupSchedule";
import {
  ServerSetupBackupMadeBy,
  ServerSetupCheckResult,
  ServerSetupStatus,
} from "../../../../Types/ServerSetup/ServerSetupChecklist";

const NOW: Date = new Date("2026-11-18T10:00:00.000Z");
const HOUR: number = 60 * 60 * 1000;

// The newest scheduled backup finished three hours before NOW, and succeeded.
const LAST_BACKUP_AT: string = new Date(NOW.getTime() - 3 * HOUR).toISOString();

function schedule(
  overrides: Partial<ServerSetupBackupSchedule> = {},
): ServerSetupBackupSchedule {
  return {
    isEnabled: true,
    frequency: BackupFrequency.Daily,
    nextBackupAt: new Date(NOW.getTime() + 21 * HOUR).toISOString(),
    isLicensed: true,
    ...overrides,
  };
}

function readCheck(): Promise<ServerSetupCheckResult> {
  return BackupsAlertReader.readCheck({ config: null, now: NOW });
}

beforeEach(() => {
  isEnterprise = true;
  readLastBackup.mockReset();
  readLastBackup.mockResolvedValue({
    succeeded: true,
    finishedAt: LAST_BACKUP_AT,
    error: null,
  });
  readSchedule.mockReset();
  readSchedule.mockResolvedValue(schedule());
});

describe("BackupsAlertReader: the Enterprise Edition's schedule (#13089)", () => {
  test("judges the last scheduled backup by a schedule that backs up on time: done", async () => {
    const check: ServerSetupCheckResult = await readCheck();

    expect(readSchedule).toHaveBeenCalledTimes(1);
    expect(check.status).toBe(ServerSetupStatus.Done);
    expect(check.backupMadeBy).toBe(ServerSetupBackupMadeBy.Schedule);
    expect(check.backupScheduleStop).toBeUndefined();
  });

  test.each<
    [ServerSetupBackupScheduleStop, Partial<ServerSetupBackupSchedule>]
  >([
    [ServerSetupBackupScheduleStop.TurnedOff, { isEnabled: false }],
    [ServerSetupBackupScheduleStop.Unlicensed, { isLicensed: false }],
    [
      ServerSetupBackupScheduleStop.Late,
      {
        frequency: BackupFrequency.EveryHour,
        nextBackupAt: new Date(NOW.getTime() - 2 * HOUR).toISOString(),
      },
    ],
  ])(
    "a schedule that stopped (%s) is out of date, with why, as Server Setup says it",
    async (
      stop: ServerSetupBackupScheduleStop,
      overrides: Partial<ServerSetupBackupSchedule>,
    ) => {
      readSchedule.mockResolvedValue(schedule(overrides));

      const check: ServerSetupCheckResult = await readCheck();

      expect(check.status).toBe(ServerSetupStatus.Stale);
      expect(check.backupScheduleStop).toBe(stop);

      const signal: ServerAlertBackupsSignal | null =
        await BackupsAlertReader.read({ config: null, now: NOW });

      expect(signal).toEqual({
        isFailing: true,
        isStale: true,
        reason: null,
        lastBackupAt: LAST_BACKUP_AT,
        isConfirmed: false,
        scheduleStop: stop,
      });
    },
  );

  test("the Community Edition, or backups never set up, has no schedule: judged as before", async () => {
    isEnterprise = false;
    readSchedule.mockResolvedValue(null);

    const check: ServerSetupCheckResult = await readCheck();

    expect(check.status).toBe(ServerSetupStatus.Done);
    expect(check.backupScheduleStop).toBeUndefined();
  });

  test("a schedule that cannot be read is no answer: nothing is said of backups this time", async () => {
    readSchedule.mockRejectedValue(new Error("statement timeout"));

    await expect(readCheck()).rejects.toThrow("statement timeout");
    await expect(
      BackupsAlertReader.read({ config: null, now: NOW }),
    ).rejects.toThrow("statement timeout");
  });
});
