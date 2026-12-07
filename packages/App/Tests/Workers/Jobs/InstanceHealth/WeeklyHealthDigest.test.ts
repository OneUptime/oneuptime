import OneUptimeDate from "Common/Types/Date";
import Email from "Common/Types/Email";
import {
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";
import {
  InstallationHealthDayScore,
  InstallationHealthHistoryAnswer,
  InstallationHealthHistoryPeriod,
} from "Common/Types/InstallationHealth/InstallationHealthHistory";
import {
  InstanceCapacityCheck,
  InstanceCapacityState,
  InstanceCapacitySetting,
} from "Common/Types/InstanceCapacity/InstanceCapacity";
import { InstanceCapacityForecastBasis } from "Common/Types/InstanceCapacity/InstanceCapacityForecast";
import ObjectID from "Common/Types/ObjectID";
import { EVERY_MONDAY_MORNING } from "Common/Utils/CronTime";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import logger from "Common/Server/Utils/Logger";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    Host: "oneuptime.acme.io",
    HttpProtocol: "https://",
    IsBillingEnabled: false,
  };
});

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return { __esModule: true, default: jest.fn() };
});

jest.mock("Common/Server/Services/GlobalConfigService", () => {
  return { __esModule: true, default: { findOneById: jest.fn() } };
});

jest.mock(
  "Common/Server/Utils/InstanceHealth/InstallationHealthHistory",
  () => {
    return { __esModule: true, readInstallationHealthHistory: jest.fn() };
  },
);

jest.mock("Common/Server/Utils/InstanceHealth/InstanceCapacityReader", () => {
  return { __esModule: true, getInstanceCapacityAnswer: jest.fn() };
});

jest.mock("Common/Server/Utils/ServerAlerts/MasterAdminRecipients", () => {
  return { __esModule: true, default: { readMasterAdmins: jest.fn() } };
});

import RunCron from "../../../../FeatureSet/Workers/Utils/Cron";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import { readInstallationHealthHistory } from "Common/Server/Utils/InstanceHealth/InstallationHealthHistory";
import { getInstanceCapacityAnswer } from "Common/Server/Utils/InstanceHealth/InstanceCapacityReader";
import MasterAdminRecipients from "Common/Server/Utils/ServerAlerts/MasterAdminRecipients";
import ServerAlertSending from "Common/Server/Utils/ServerAlerts/ServerAlertSending";
import {
  runWeeklyHealthDigestWithLock,
  sendWeeklyHealthDigest,
  WEEKLY_HEALTH_DIGEST_JOB_NAME,
  WEEKLY_HEALTH_DIGEST_SENDERS,
  WeeklyHealthDigestRun,
  WeeklyHealthDigestSenders,
} from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/WeeklyHealthDigest";
import * as InstanceHealthLock from "../../../../FeatureSet/Workers/Jobs/InstanceHealth/InstanceHealthLock";
import { ENTERPRISE_OWNED_JOB_NAMES } from "../../../../Utils/EnterpriseLoader";

/*
 * THE WEEK OF ONEUPTIME HEALTH, EMAILED ON MONDAY MORNINGS
 * (Workers' InstanceHealth:WeeklyHealthDigest, #12801).
 *
 * On Mondays from 08:00, under the instance-health lease, the master admins
 * and the Admin Notification Email are each emailed the week once: what
 * opened and cleared, with links to OneUptime Health, and what runs out
 * within 30 days. A quiet week sends nothing, and a master admin turns it
 * off on the Outage Notifications card.
 *
 * The database, the record and the capacity checks are stood in for.
 */

// A Monday, 08:00 UTC.
const NOW: Date = new Date("2026-12-07T08:00:00.000Z");

const findOneByIdMock: jest.MockedFunction<
  typeof GlobalConfigService.findOneById
> = GlobalConfigService.findOneById as jest.MockedFunction<
  typeof GlobalConfigService.findOneById
>;
const historyMock: jest.MockedFunction<typeof readInstallationHealthHistory> =
  readInstallationHealthHistory as jest.MockedFunction<
    typeof readInstallationHealthHistory
  >;
const capacityMock: jest.MockedFunction<typeof getInstanceCapacityAnswer> =
  getInstanceCapacityAnswer as jest.MockedFunction<
    typeof getInstanceCapacityAnswer
  >;
const mastersMock: jest.MockedFunction<
  typeof MasterAdminRecipients.readMasterAdmins
> = MasterAdminRecipients.readMasterAdmins as jest.MockedFunction<
  typeof MasterAdminRecipients.readMasterAdmins
>;

const getPeriod: (data: {
  key: string;
  title: string;
  level?: InstallationHealthLevel | undefined;
  openedAt: string;
  clearedAt?: string | null | undefined;
  adminPath?: string | null | undefined;
}) => InstallationHealthHistoryPeriod = (data: {
  key: string;
  title: string;
  level?: InstallationHealthLevel | undefined;
  openedAt: string;
  clearedAt?: string | null | undefined;
  adminPath?: string | null | undefined;
}): InstallationHealthHistoryPeriod => {
  const level: InstallationHealthLevel =
    data.level || InstallationHealthLevel.Fix;
  const finding: InstallationHealthFinding = {
    id: data.key,
    level: level,
    title: data.title,
    words: data.title,
    fix: null,
    values: {},
    adminPath: data.adminPath ?? null,
    guidePath: null,
    sentence: data.title,
    fixSentence: null,
  };

  return {
    findingKey: data.key,
    kind: data.key,
    level: level,
    lastLevel: level,
    openedAt: data.openedAt,
    lastSeenAt: data.clearedAt || NOW.toISOString(),
    clearedAt: data.clearedAt ?? null,
    closedAt: data.clearedAt ?? null,
    checkCount: 12,
    finding: finding,
    worstFinding: finding,
  };
};

const getHistory: (
  periods: Array<InstallationHealthHistoryPeriod>,
) => InstallationHealthHistoryAnswer = (
  periods: Array<InstallationHealthHistoryPeriod>,
): InstallationHealthHistoryAnswer => {
  const days: Array<InstallationHealthDayScore> = [];

  for (let index: number = 0; index < 8; index++) {
    days.push({
      startsAt: new Date(
        Date.UTC(2026, 10, 30) + index * 24 * 60 * 60 * 1000,
      ).toISOString(),
      checkCount: 288,
      checksWithoutFix: 288,
      checksWithWarning: 0,
      scorePercent: 100,
    });
  }

  return {
    from: "2026-11-30T00:00:00.000Z",
    to: NOW.toISOString(),
    timezone: "UTC",
    firstCheckAt: "2026-10-01T00:00:00.000Z",
    lastCheckAt: NOW.toISOString(),
    isRecording: true,
    periods: periods,
    days: days,
    gaps: [],
    changes: [],
  };
};

const CLICKHOUSE_DOWN: InstallationHealthHistoryPeriod = getPeriod({
  key: "clickhouse",
  title: "ClickHouse is not answering",
  openedAt: "2026-12-06T20:00:00.000Z",
});

const MIGRATION_FAILED: InstallationHealthHistoryPeriod = getPeriod({
  key: "migration-failed",
  title: "A database migration failed",
  openedAt: "2026-12-02T10:00:00.000Z",
  clearedAt: "2026-12-02T12:30:00.000Z",
  adminPath: "/admin/settings/migrations",
});

const getConfig: (data: {
  isWeeklyHealthDigestOn?: boolean | undefined;
  adminNotificationEmail?: string | undefined;
}) => GlobalConfig = (data: {
  isWeeklyHealthDigestOn?: boolean | undefined;
  adminNotificationEmail?: string | undefined;
}): GlobalConfig => {
  const config: GlobalConfig = new GlobalConfig();

  if (data.isWeeklyHealthDigestOn !== undefined) {
    config.isWeeklyHealthDigestOn = data.isWeeklyHealthDigestOn;
  }

  if (data.adminNotificationEmail) {
    config.adminNotificationEmail = new Email(data.adminNotificationEmail);
  }

  return config;
};

interface SentEmail {
  to: string;
  title: string;
  body: string;
}

let sent: Array<SentEmail>;

const senders: WeeklyHealthDigestSenders = {
  email: async (data: {
    to: Email;
    title: string;
    body: string;
  }): Promise<boolean> => {
    sent.push({ to: data.to.toString(), title: data.title, body: data.body });
    return true;
  },
};

const send: () => Promise<WeeklyHealthDigestRun> =
  async (): Promise<WeeklyHealthDigestRun> => {
    return await sendWeeklyHealthDigest({ now: NOW, senders: senders });
  };

// The settings the job reads, as the mock above holds them: OneUptime Cloud is one test's.
const environment: { IsBillingEnabled: boolean } = jest.requireMock(
  "Common/Server/EnvironmentConfig",
);

// What RunCron was handed as the modules loaded, before any test cleared it.
const cronCalls: Array<Array<unknown>> = (
  RunCron as jest.Mock
).mock.calls.slice() as Array<Array<unknown>>;

beforeEach(() => {
  sent = [];
  environment.IsBillingEnabled = false;
  findOneByIdMock
    .mockReset()
    .mockResolvedValue(getConfig({ adminNotificationEmail: "ops@acme.io" }));
  historyMock
    .mockReset()
    .mockResolvedValue(getHistory([CLICKHOUSE_DOWN, MIGRATION_FAILED]));
  capacityMock
    .mockReset()
    .mockResolvedValue({ results: [], checkedAt: NOW.toISOString() });
  mastersMock.mockReset().mockResolvedValue([
    { id: ObjectID.generate(), email: new Email("ada@acme.io") },
    // The Admin Notification Email, again: emailed once.
    { id: ObjectID.generate(), email: new Email("OPS@acme.io") },
    { id: ObjectID.generate(), email: null },
  ]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a week with findings", () => {
  test("each master admin and the Admin Notification Email get one email: what opened and cleared, with links to OneUptime Health", async () => {
    expect(await send()).toEqual({ skipped: null, sentTo: 2 });

    expect(
      sent.map((email: SentEmail): string => {
        return email.to.toLowerCase();
      }),
    ).toEqual(["ada@acme.io", "ops@acme.io"]);

    const email: SentEmail = sent[0]!;

    expect(email.title).toBe(
      "OneUptime Health of oneuptime.acme.io this week: 1 to fix",
    );
    expect(email.body).toContain(
      "- To fix: ClickHouse is not answering - open since 2026-12-06 20:00 UTC. https://oneuptime.acme.io/admin/health",
    );
    expect(email.body).toContain(
      "- To fix: A database migration failed - cleared 2026-12-02 12:30 UTC, after 2\u00A0h 30\u00A0min. https://oneuptime.acme.io/admin/settings/migrations",
    );
    expect(email.body).toContain(
      "OneUptime Health: https://oneuptime.acme.io/admin/health",
    );
    expect(sent[1]!.body).toBe(email.body);
  });

  test("the week is read from the record: its seven whole days and today's, in UTC", async () => {
    await send();

    expect(historyMock).toHaveBeenCalledWith({
      days: 8,
      timezone: "UTC",
      now: NOW,
      withActorNames: false,
    });
    expect(findOneByIdMock).toHaveBeenCalledWith({
      id: ObjectID.getZeroObjectID(),
      select: { isWeeklyHealthDigestOn: true, adminNotificationEmail: true },
      props: { isRoot: true },
    });
  });

  test("one that does not take it keeps no other from being sent it", async () => {
    const warnSpy: jest.SpyInstance = jest
      .spyOn(logger, "warn")
      .mockImplementation((): void => {});
    const refusing: WeeklyHealthDigestSenders = {
      email: async (data: { to: Email }): Promise<boolean> => {
        if (data.to.toString() === "ada@acme.io") {
          throw new Error("SMTP went away");
        }

        sent.push({ to: data.to.toString(), title: "", body: "" });
        return true;
      },
    };

    expect(
      await sendWeeklyHealthDigest({ now: NOW, senders: refusing }),
    ).toEqual({ skipped: null, sentTo: 1 });
    expect(sent).toHaveLength(1);
    expect(warnSpy).toHaveBeenCalledWith(
      expect.stringContaining("SMTP went away"),
    );
  });
});

describe("a quiet week", () => {
  test("no finding and nothing running out within 30 days: nothing is sent", async () => {
    historyMock.mockResolvedValue(getHistory([]));
    capacityMock.mockResolvedValue({
      results: [
        {
          check: InstanceCapacityCheck.ClickhouseDisk,
          state: InstanceCapacityState.Healthy,
          setting: InstanceCapacitySetting.ClickhouseDisk,
          clickhouseDisk: {
            host: "ch-0",
            diskName: "default",
            usedBytes: 10,
            totalBytes: 100,
            percent: 10,
            forecast: {
              state: "days",
              days: 120,
              perDay: 1,
              basis: InstanceCapacityForecastBasis.Partitions,
            },
          },
        },
      ],
      checkedAt: NOW.toISOString(),
    });

    expect(await send()).toEqual({ skipped: "nothing-to-say", sentTo: 0 });
    expect(sent).toEqual([]);
  });

  test("a disk that fills within 30 days is something to say", async () => {
    historyMock.mockResolvedValue(getHistory([]));
    capacityMock.mockResolvedValue({
      results: [
        {
          check: InstanceCapacityCheck.ClickhouseDisk,
          state: InstanceCapacityState.NearLimit,
          setting: InstanceCapacitySetting.ClickhouseDisk,
          clickhouseDisk: {
            host: "ch-0",
            diskName: "default",
            usedBytes: 80,
            totalBytes: 100,
            percent: 80,
            forecast: {
              state: "days",
              days: 12,
              perDay: 1,
              basis: InstanceCapacityForecastBasis.Partitions,
            },
          },
        },
      ],
      checkedAt: NOW.toISOString(),
    });

    expect(await send()).toEqual({ skipped: null, sentTo: 2 });
    expect(sent[0]!.body).toContain(
      "- ClickHouse disk default on ch-0: in about 12\u00A0days.",
    );
  });

  test("what runs out that cannot be read is left out, and the rest is sent", async () => {
    const warnSpy: jest.SpyInstance = jest
      .spyOn(logger, "warn")
      .mockImplementation((): void => {});
    capacityMock.mockRejectedValue(new Error("ClickHouse went away"));

    expect(await send()).toEqual({ skipped: null, sentTo: 2 });
    expect(sent[0]!.body).not.toContain("Running out within");
    expect(warnSpy).toHaveBeenCalledWith(
      expect.stringContaining("ClickHouse went away"),
    );
  });
});

describe("turned off", () => {
  test("by a master admin: nothing is read, nothing is sent", async () => {
    findOneByIdMock.mockResolvedValue(
      getConfig({
        isWeeklyHealthDigestOn: false,
        adminNotificationEmail: "ops@acme.io",
      }),
    );

    expect(await send()).toEqual({ skipped: "turned-off", sentTo: 0 });
    expect(historyMock).not.toHaveBeenCalled();
    expect(sent).toEqual([]);
  });

  test("on OneUptime Cloud, until a master admin turns it on", async () => {
    environment.IsBillingEnabled = true;

    expect(await send()).toEqual({ skipped: "turned-off", sentTo: 0 });

    findOneByIdMock.mockResolvedValue(
      getConfig({
        isWeeklyHealthDigestOn: true,
        adminNotificationEmail: "ops@acme.io",
      }),
    );

    expect(await send()).toEqual({ skipped: null, sentTo: 2 });
  });
});

describe("nobody to tell", () => {
  test("no master admin with an email and no Admin Notification Email: said in the log", async () => {
    const warnSpy: jest.SpyInstance = jest
      .spyOn(logger, "warn")
      .mockImplementation((): void => {});
    findOneByIdMock.mockResolvedValue(getConfig({}));
    mastersMock.mockResolvedValue([{ id: ObjectID.generate(), email: null }]);

    expect(await send()).toEqual({ skipped: "nobody-to-tell", sentTo: 0 });
    expect(warnSpy).toHaveBeenCalledWith(
      expect.stringContaining("reached nobody"),
    );
  });
});

describe("how it is sent", () => {
  test("through the server's own email, as outage notifications are", async () => {
    const emailSpy: jest.SpyInstance = jest
      .spyOn(ServerAlertSending, "email")
      .mockResolvedValue({ took: true, said: null });

    expect(
      await WEEKLY_HEALTH_DIGEST_SENDERS.email({
        to: new Email("ada@acme.io"),
        title: "Title",
        body: "Body",
      }),
    ).toBe(true);
    expect(emailSpy).toHaveBeenCalledWith({
      to: new Email("ada@acme.io"),
      title: "Title",
      body: "Body",
    });

    emailSpy.mockResolvedValue({ took: false, said: "SMTP is not set up." });

    expect(
      await WEEKLY_HEALTH_DIGEST_SENDERS.email({
        to: new Email("ada@acme.io"),
        title: "Title",
        body: "Body",
      }),
    ).toBe(false);
  });
});

describe("the job's schedule", () => {
  test("Monday mornings at 08:00, under the instance-health lease", async () => {
    expect(EVERY_MONDAY_MORNING).toBe("0 8 * * 1");
    expect(cronCalls).toContainEqual([
      WEEKLY_HEALTH_DIGEST_JOB_NAME,
      {
        schedule: EVERY_MONDAY_MORNING,
        runOnStartup: false,
        timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(
          InstanceHealthLock.INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
        ),
      },
      expect.any(Function),
    ]);

    const leaseSpy: jest.SpyInstance = jest
      .spyOn(InstanceHealthLock, "runWithInstanceHealthLease")
      .mockResolvedValue(undefined as never);

    await runWeeklyHealthDigestWithLock();

    expect(leaseSpy).toHaveBeenCalledWith({
      jobName: WEEKLY_HEALTH_DIGEST_JOB_NAME,
      lockLabel: "oneuptime:instance-health:weekly-health-digest",
      leaseTtlInSeconds:
        InstanceHealthLock.INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
      run: expect.any(Function),
    });
  });

  test("a tick that fails is logged, and fails its job (#12930)", async () => {
    const errorSpy: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {});
    jest
      .spyOn(InstanceHealthLock, "runWithInstanceHealthLease")
      .mockRejectedValue(new Error("Valkey went away") as never);

    const tick: () => Promise<void> = cronCalls.find(
      (call: Array<unknown>): boolean => {
        return call[0] === WEEKLY_HEALTH_DIGEST_JOB_NAME;
      },
    )![2] as () => Promise<void>;

    await expect(tick()).rejects.toThrow("Valkey went away");
    expect(errorSpy).toHaveBeenCalledWith(
      expect.stringContaining("Valkey went away"),
    );
  });

  test("is a core job on every edition", () => {
    expect(ENTERPRISE_OWNED_JOB_NAMES).not.toContain(
      WEEKLY_HEALTH_DIGEST_JOB_NAME,
    );
  });
});
