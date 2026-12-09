import {
  SERVER_ALERTS_JOB_NAME,
  SERVER_ALERT_SENDERS,
  ServerAlertSenders,
  forgetReachLogged,
  tellMasterAdmins,
} from "../../FeatureSet/Workers/Jobs/ServerAlerts/TellMasterAdmins";
import { runWithInstanceHealthLease } from "../../FeatureSet/Workers/Jobs/InstanceHealth/InstanceHealthLock";
import RunCron from "../../FeatureSet/Workers/Utils/Cron";
import OwnCheckRuns, {
  OwnCheck,
} from "Common/Server/Utils/InstanceHealth/OwnCheckRuns";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import PushNotificationService from "Common/Server/Services/PushNotificationService";
import UserPushService from "Common/Server/Services/UserPushService";
import UserService from "Common/Server/Services/UserService";
import ServerSendingStatus from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import GlobalProbesBehind from "Common/Server/Utils/Probe/GlobalProbesBehind";
import CustomChannelHealthReader from "Common/Server/Utils/Notification/CustomChannelHealthReader";
import WorkspaceAppHealthStatus from "Common/Server/Utils/Workspace/WorkspaceAppHealthStatus";
import CapacityEmailCoverage from "Common/Server/Utils/ServerAlerts/CapacityEmailCoverage";
import BackupsAlertReader from "Common/Server/Utils/ServerAlerts/BackupsAlertReader";
import FindingAlertsReader from "Common/Server/Utils/ServerAlerts/FindingAlertsReader";
import logger, { OPERATOR_NOTICE } from "Common/Server/Utils/Logger";
import {
  PROBE_ALARM_ATTRIBUTE_KEY,
  PROBE_ALARM_LOG_PREFIX,
  ProbeAlarm,
} from "Common/Server/Utils/Probe/ProbeAlarmLog";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import UserPush from "Common/Models/DatabaseModels/UserPush";
import User from "Common/Models/DatabaseModels/User";
import Email from "Common/Types/Email";
import CustomChannelHealthUtil, {
  CustomChannelFailure,
  CustomChannelHealthFact,
} from "Common/Types/CustomNotificationChannel/CustomChannelHealth";
import {
  InstallationHealthFinding,
  InstallationHealthLevel,
  InstallationHealthProbeBehind,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { InstallationHealthHistoryPeriod } from "Common/Types/InstallationHealth/InstallationHealthHistory";
import { ProbeBehindWork } from "Common/Types/Probe/ProbeBehind";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Phone from "Common/Types/Phone";
import PushDeviceType from "Common/Types/PushNotification/PushDeviceType";
import { ServerAlertBackupsSignal } from "Common/Types/ServerSending/BackupAlerts";
import { FINDING_ALERTS_STATE_KEY } from "Common/Types/ServerSending/FindingAlerts";
import {
  SERVER_ALERT_MIN_INTERVAL_MS,
  SERVER_ALERT_REMINDER_MS,
  ServerAlertClusterSignals,
  ServerAlertCondition,
  ServerAlertSubject,
} from "Common/Types/ServerSending/ServerAlerts";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "Common/Types/ServerSending/ServerSendingStatus";
import { ServerSetupBackupScheduleStop } from "Common/Types/ServerSetup/ServerSetupBackupSchedule";
import WorkspaceAppHealthUtil, {
  MicrosoftTeamsAppHealthEntry,
  WorkspaceAppProblem,
  WorkspaceAppSetting,
  WorkspaceAppStatus,
} from "Common/Types/Workspace/WorkspaceAppHealth";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";

/*
 * TELLING MASTER ADMINS WHEN THE SERVER'S EMAIL OR GLOBAL PROBES STOP, AS A
 * JOB (#6879).
 *
 * Every five minutes, under the instance-health lease, the job compares
 * where the server stands with what it last told, and tells only a change:
 *
 *   - email that stops working is told by push and SMS, never by email, and
 *     once more when it works again - not again while it stays as it is,
 *     and at most once an hour;
 *   - every global probe going quiet is told by email too, and so is one
 *     falling behind, its monitors checked or its network devices polled
 *     later than their interval, and all keeping up again (#9500);
 *   - with no channel that can carry it, nothing is sent and nothing is
 *     thrown; a channel that refuses does not keep the others from going;
 *   - OneUptime Cloud sends nothing until its operator chooses;
 *   - the pushes go to the master admins' own devices only;
 *   - while a global probe has been behind for minutes, every run raises
 *     an alarm in the server log, an error line, whatever master admins
 *     are told - on OneUptime Cloud with no channel chosen too;
 *   - backups that fail or stop, and what OneUptime Health finds to fix,
 *     are told the same way, and what was told of each finding is kept
 *     beside the subjects' (#12788).
 *
 * The database, where the server stands, and the senders are stood in for.
 */

type Flags = { billingEnabled: boolean };

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  const flags: Flags = { billingEnabled: false };

  const mocked: Record<string, unknown> = {
    ...actual,
    __esModule: true,
    Host: "oneuptime.acme.io",
    mockFlags: flags,
  };

  Object.defineProperty(mocked, "IsBillingEnabled", {
    get: (): boolean => {
      return flags.billingEnabled;
    },
  });

  return mocked;
});

// RunCron registers a repeatable BullMQ job at import time.
jest.mock("../../FeatureSet/Workers/Utils/Cron", () => {
  return { __esModule: true, default: jest.fn() };
});

// The lease is Redis's; here it runs the job once, as a replica that took it does.
jest.mock(
  "../../FeatureSet/Workers/Jobs/InstanceHealth/InstanceHealthLock",
  () => {
    return {
      __esModule: true,
      INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES: 15,
      INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS: 1200,
      runWithInstanceHealthLease: jest.fn(
        async (data: { run: () => Promise<void> }): Promise<void> => {
          await data.run();
        },
      ),
    };
  },
);

jest.mock("Common/Server/Services/GlobalConfigService", () => {
  return {
    __esModule: true,
    default: { findOneById: jest.fn(), updateOneById: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/ServerSending/ServerSendingStatus", () => {
  return { __esModule: true, default: { getAnswer: jest.fn() } };
});

/*
 * Which global probes are behind, as OneUptime Health reads them; the
 * alarm's rules (getAlarmText) are the real ones.
 */
jest.mock("Common/Server/Utils/Probe/GlobalProbesBehind", () => {
  type AlarmRules = {
    getAlarmEntries: (...args: Array<unknown>) => unknown;
    getAlarmText: (...args: Array<unknown>) => unknown;
  };

  const actual: { default: AlarmRules } = jest.requireActual(
    "Common/Server/Utils/Probe/GlobalProbesBehind",
  ) as { default: AlarmRules };

  return {
    __esModule: true,
    default: {
      read: jest.fn(),
      getAlarmEntries: actual.default.getAlarmEntries.bind(actual.default),
      getAlarmText: actual.default.getAlarmText.bind(actual.default),
    },
  };
});

jest.mock("Common/Server/Services/UserService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Services/UserPushService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Services/PushNotificationService", () => {
  return { __esModule: true, default: { sendPushNotification: jest.fn() } };
});

// The custom channels that are on, as OneUptime Health reads them (#12943).
jest.mock("Common/Server/Utils/Notification/CustomChannelHealthReader", () => {
  return { __esModule: true, default: { readChannelsThatAreOn: jest.fn() } };
});

// Where the server's own Slack and Microsoft Teams apps stand, as OneUptime Health reads them (#13056).
jest.mock("Common/Server/Utils/Workspace/WorkspaceAppHealthStatus", () => {
  return { __esModule: true, default: { readStatuses: jest.fn() } };
});

// What OneUptime Health found, period by period, as the Workers keep it (#12788).
jest.mock("Common/Server/Utils/ServerAlerts/FindingAlertsReader", () => {
  return { __esModule: true, default: { readPeriods: jest.fn() } };
});

// Where the backups stand, as the server setup checklist reads them (#12788).
jest.mock("Common/Server/Utils/ServerAlerts/BackupsAlertReader", () => {
  return {
    __esModule: true,
    BACKUPS_ALERT_SELECT: {},
    default: { read: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/Logger");

// What the job module registered when it was imported, before any test ran.
const registrations: Array<Array<unknown>> = [
  ...(RunCron as unknown as jest.Mock).mock.calls,
];

const flags: Flags = (
  jest.requireMock("Common/Server/EnvironmentConfig") as { mockFlags: Flags }
).mockFlags;

const findOneById: jest.Mock =
  GlobalConfigService.findOneById as unknown as jest.Mock;
const updateOneById: jest.Mock =
  GlobalConfigService.updateOneById as unknown as jest.Mock;
const getAnswer: jest.Mock =
  ServerSendingStatus.getAnswer as unknown as jest.Mock;
const readBehind: jest.Mock = GlobalProbesBehind.read as unknown as jest.Mock;
const readCustomChannels: jest.Mock =
  CustomChannelHealthReader.readChannelsThatAreOn as unknown as jest.Mock;
const readWorkspaceApps: jest.Mock =
  WorkspaceAppHealthStatus.readStatuses as unknown as jest.Mock;
const readFindingPeriods: jest.MockedFunction<
  typeof FindingAlertsReader.readPeriods
> = jest.mocked(FindingAlertsReader.readPeriods);
const readBackupsSignal: jest.MockedFunction<typeof BackupsAlertReader.read> =
  jest.mocked(BackupsAlertReader.read);

const NOW: Date = new Date("2026-11-18T10:00:00.000Z");

const later: (minutes: number) => Date = (minutes: number): Date => {
  return new Date(NOW.getTime() + minutes * 60 * 1000);
};

interface Sent {
  channel: "push" | "sms" | "email";
  to?: string;
  title?: string;
  text: string;
  // The page a push opens (#12790).
  clickAction?: string | undefined;
}

let sent: Array<Sent> = [];
let refusing: Set<string> = new Set<string>();

const senders: ServerAlertSenders = {
  push: async (data: {
    title: string;
    body: string;
    clickAction?: string | undefined;
  }): Promise<boolean> => {
    if (refusing.has("push")) {
      throw new Error("relay is down");
    }

    sent.push({
      channel: "push",
      title: data.title,
      text: data.body,
      ...(data.clickAction ? { clickAction: data.clickAction } : {}),
    });
    return true;
  },
  sms: async (data: { to: Phone; text: string }): Promise<boolean> => {
    if (refusing.has("sms")) {
      return false;
    }

    sent.push({ channel: "sms", to: data.to.toString(), text: data.text });
    return true;
  },
  email: async (data: {
    to: Email;
    title: string;
    body: string;
  }): Promise<boolean> => {
    sent.push({
      channel: "email",
      to: data.to.toString(),
      title: data.title,
      text: data.body,
    });
    return true;
  },
};

// The one settings row, as the job reads and writes it.
let stored: {
  serverAlertPhoneNumber: Phone | undefined;
  isServerAlertPushOn: boolean | undefined;
  adminNotificationEmail: Email | undefined;
  serverAlertState: JSONObject | undefined;
};

function standing(
  states: Partial<Record<ServerSendingChannel, ServerSendingState>> = {},
  probes: { total: number; reporting: number } | null = {
    total: 2,
    reporting: 2,
  },
): ServerSendingStatusAnswer {
  return {
    channels: [
      ServerSendingChannel.Email,
      ServerSendingChannel.SMS,
      ServerSendingChannel.Call,
      ServerSendingChannel.Push,
    ].map((channel: ServerSendingChannel): ServerChannelStatus => {
      return {
        channel: channel,
        state: states[channel] || ServerSendingState.Working,
      } as ServerChannelStatus;
    }),
    globalProbes: probes,
  };
}

async function runAt(
  now: Date,
  answer: ServerSendingStatusAnswer,
): Promise<void> {
  getAnswer.mockResolvedValue(answer as never);
  await tellMasterAdmins({ now, senders });
}

beforeEach(() => {
  jest.clearAllMocks();
  sent = [];
  refusing = new Set<string>();
  flags.billingEnabled = false;
  readBehind.mockResolvedValue([] as never);
  // Custom channels not active: nothing said of them.
  readCustomChannels.mockResolvedValue(null as never);
  // Neither the Slack app nor the Microsoft Teams app set up: nothing said of them.
  readWorkspaceApps.mockResolvedValue([] as never);
  // Nothing found to fix, and backups never set up (#12788): a test says otherwise.
  readFindingPeriods.mockResolvedValue([] as never);
  readBackupsSignal.mockResolvedValue(null as never);
  // No master admin, and so no device (#12787): a test names its own.
  (UserService.findBy as unknown as jest.Mock).mockResolvedValue([] as never);
  (UserPushService.findBy as unknown as jest.Mock).mockResolvedValue(
    [] as never,
  );

  stored = {
    serverAlertPhoneNumber: new Phone("+15550100"),
    isServerAlertPushOn: undefined,
    adminNotificationEmail: new Email("ops@example.test"),
    serverAlertState: undefined,
  };

  findOneById.mockImplementation(async (): Promise<GlobalConfig> => {
    return {
      ...stored,
    } as unknown as GlobalConfig;
  });

  updateOneById.mockImplementation(async (data: unknown): Promise<void> => {
    const update: { data: { serverAlertState: JSONObject } } = data as {
      data: { serverAlertState: JSONObject };
    };
    stored.serverAlertState = update.data.serverAlertState;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the job", () => {
  test("runs every five minutes, under the instance-health lease", async () => {
    expect(registrations).toHaveLength(1);
    expect(registrations[0]![0]).toBe(SERVER_ALERTS_JOB_NAME);
    expect(registrations[0]![1]).toMatchObject({ schedule: EVERY_FIVE_MINUTE });

    const recordSpy: SpyInstance<typeof OwnCheckRuns.record> = jest
      .spyOn(OwnCheckRuns, "record")
      .mockResolvedValue(undefined);

    getAnswer.mockResolvedValue(standing() as never);
    await (registrations[0]![2] as () => Promise<void>)();

    expect(runWithInstanceHealthLease).toHaveBeenCalledWith(
      expect.objectContaining({ jobName: SERVER_ALERTS_JOB_NAME }),
    );
    // Each look is recorded, so OneUptime Health says when none has been for 15 minutes (#12927).
    expect(recordSpy).toHaveBeenCalledWith(OwnCheck.ServerAlerts);
  });
});

describe("email that stops working", () => {
  // #12787: a server that was broken when it was upgraded says so, once.
  test("the first look tells email that fails already, once, by push and SMS", async () => {
    await runAt(
      NOW,
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );

    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["push", "sms"]);
    expect(updateOneById).toHaveBeenCalledTimes(1);

    sent = [];
    await runAt(
      later(5),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );

    expect(sent).toEqual([]);
  });

  test("the first look only notes email that works", async () => {
    await runAt(NOW, standing());

    expect(sent).toEqual([]);
    expect(updateOneById).toHaveBeenCalledTimes(1);
  });

  test("is told by push and SMS, never by email, and once only", async () => {
    await runAt(NOW, standing());
    updateOneById.mockClear();

    await runAt(
      later(5),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );

    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["push", "sms"]);
    expect(sent[1]).toMatchObject({ to: "+15550100" });
    expect(sent[1]!.text).toContain("oneuptime.acme.io");
    expect(sent[1]!.text).toContain("stopped working");
    expect(updateOneById).toHaveBeenCalledTimes(1);

    // Five minutes on, still failing: nothing more, and nothing written.
    sent = [];
    updateOneById.mockClear();
    await runAt(
      later(10),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );

    expect(sent).toEqual([]);
    expect(updateOneById).not.toHaveBeenCalled();
  });

  test("working again is told once more, on the next run after the message that it stopped (#13065)", async () => {
    await runAt(NOW, standing());
    await runAt(
      later(5),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );
    sent = [];

    // Back fifteen minutes on: told now, not an hour after it was told it stopped.
    await runAt(later(20), standing());

    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["push", "sms"]);
    expect(sent[0]!.text).toContain("works again");

    // Failing again within the hour of that: it waits for the hour.
    sent = [];
    await runAt(
      later(30),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );
    expect(sent).toEqual([]);

    await runAt(
      later(20 + SERVER_ALERT_MIN_INTERVAL_MS / 60000),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );
    expect(sent.length).toBeGreaterThan(0);
  });

  // #12788: one message when it stops, one a day while it stays.
  test("failing still a day after it was told, it is told once more, saying for how long", async () => {
    const failing: ServerSendingStatusAnswer = standing({
      [ServerSendingChannel.Email]: ServerSendingState.Failing,
    });

    await runAt(NOW, standing());
    await runAt(later(5), failing);
    sent = [];

    // A minute short of a day since it was told: nothing more.
    await runAt(later(5 + SERVER_ALERT_REMINDER_MS / 60000 - 1), failing);
    expect(sent).toEqual([]);

    await runAt(later(5 + SERVER_ALERT_REMINDER_MS / 60000), failing);

    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["push", "sms"]);
    expect(sent[0]!.title).toBe(
      "Still, after 24 hours: Email from oneuptime.acme.io stopped working",
    );
    expect(sent[1]!.text).toMatch(/^Still, after 24 hours: Email from /);
    expect(
      (stored.serverAlertState as JSONObject)[ServerAlertSubject.Email],
    ).toMatchObject({
      told: ServerAlertCondition.Failing,
      toldAt: later(5 + SERVER_ALERT_REMINDER_MS / 60000).toISOString(),
      since: later(5).toISOString(),
    });

    // Not again the run after.
    sent = [];
    await runAt(later(10 + SERVER_ALERT_REMINDER_MS / 60000), failing);
    expect(sent).toEqual([]);
  });

  test("with no channel that can carry it, nothing is sent and nothing is thrown", async () => {
    await runAt(NOW, standing());
    updateOneById.mockClear();

    await expect(
      runAt(
        later(5),
        standing({
          [ServerSendingChannel.Email]: ServerSendingState.Failing,
          [ServerSendingChannel.SMS]: ServerSendingState.NotSetUp,
          [ServerSendingChannel.Push]: ServerSendingState.Failing,
        }),
      ),
    ).resolves.toBeUndefined();

    expect(sent).toEqual([]);
    expect(updateOneById).not.toHaveBeenCalled();
  });

  test("a channel that refuses keeps no other from going, and throws nothing", async () => {
    await runAt(NOW, standing());
    refusing.add("push");

    await expect(
      runAt(
        later(5),
        standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
      ),
    ).resolves.toBeUndefined();

    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["sms"]);
    expect(
      (stored.serverAlertState as JSONObject)[ServerAlertSubject.Email],
    ).toMatchObject({ told: ServerAlertCondition.Failing });
  });

  test("when every channel refuses, it is tried again after the hour", async () => {
    await runAt(NOW, standing());
    refusing.add("push");
    refusing.add("sms");

    await runAt(
      later(5),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );
    expect(sent).toEqual([]);

    refusing = new Set<string>();

    await runAt(
      later(15),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );
    expect(sent).toEqual([]);

    await runAt(
      later(5 + SERVER_ALERT_MIN_INTERVAL_MS / 60000),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );
    expect(sent).toHaveLength(2);
  });

  test("when every channel refuses, the server log says so at every LOG_LEVEL but OFF (#12762)", async () => {
    await runAt(NOW, standing());
    refusing.add("push");
    refusing.add("sms");
    (logger.warn as unknown as jest.Mock).mockClear();

    await runAt(
      later(5),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );

    const lines: Array<Array<unknown>> = (
      logger.warn as unknown as jest.Mock
    ).mock.calls.filter((call: Array<unknown>): boolean => {
      return String(call[0]).includes("no channel took the message");
    });

    expect(lines).toHaveLength(1);
    expect(String(lines[0]![0])).toContain(
      "Master admins could not be told that",
    );
    // The only trace that an outage reached nobody: never below the level.
    expect(lines[0]![1]).toBe(OPERATOR_NOTICE);
    expect(OPERATOR_NOTICE).toEqual({ "oneuptime.log.notice": true });
  });
});

describe("every global probe going quiet", () => {
  test("is told by push, SMS and the Admin Notification Email", async () => {
    await runAt(NOW, standing());

    await runAt(later(5), standing({}, { total: 2, reporting: 0 }));

    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["push", "sms", "email"]);
    expect(sent[2]).toMatchObject({ to: "ops@example.test" });
    expect(sent[2]!.title).toContain("No global probe");
  });
});

/*
 * A global probe falling behind (#9500): its monitors checked, or its
 * network devices polled, later than their interval, as OneUptime Health
 * finds it. The same path and the same rules as the rest.
 */
describe("a global probe falling behind", () => {
  const BEHIND: Array<InstallationHealthProbeBehind> = [
    {
      id: "11111111-1111-4111-8111-111111111111",
      name: "Probe-1",
      since: "2026-11-18T09:50:00.000Z",
      work: ProbeBehindWork.DevicePolls,
    },
  ];

  async function behindAt(
    now: Date,
    behind: Array<InstallationHealthProbeBehind>,
    probes: { total: number; reporting: number } = { total: 2, reporting: 2 },
  ): Promise<void> {
    readBehind.mockResolvedValue(behind as never);
    await runAt(now, standing({}, probes));
  }

  test("is told by push, SMS and the Admin Notification Email, naming the probe and what it is behind on", async () => {
    await behindAt(NOW, []);
    expect(sent).toEqual([]);

    await behindAt(later(5), BEHIND);

    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["push", "sms", "email"]);
    expect(sent[1]).toMatchObject({ to: "+15550100" });
    expect(sent[2]).toMatchObject({ to: "ops@example.test" });
    expect(sent[0]!.title).toBe(
      "Global probe Probe-1 of oneuptime.acme.io is behind",
    );
    expect(sent[1]!.text).toContain(
      "its network devices are polled less often than set",
    );
    expect(
      (stored.serverAlertState as JSONObject)[
        ServerAlertSubject.GlobalProbesBehind
      ],
    ).toMatchObject({ told: ServerAlertCondition.Failing });
  });

  test("still behind five minutes on says nothing more and writes nothing; keeping up again is told on the next run (#13065)", async () => {
    await behindAt(NOW, []);
    await behindAt(later(5), BEHIND);
    sent = [];
    updateOneById.mockClear();

    await behindAt(later(10), BEHIND);
    expect(sent).toEqual([]);
    expect(updateOneById).not.toHaveBeenCalled();

    // Caught up fifteen minutes after the message: told on that run.
    await behindAt(later(20), []);

    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["push", "sms", "email"]);
    expect(sent[0]!.text).toBe(
      "Global probes of oneuptime.acme.io keep up again: none is behind.",
    );
  });

  // #12787: one behind when the server is upgraded is told, once.
  test("the first look after an upgrade tells a probe already behind, once", async () => {
    await behindAt(NOW, BEHIND);

    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["push", "sms", "email"]);
    expect(
      (stored.serverAlertState as JSONObject)[
        ServerAlertSubject.GlobalProbesBehind
      ],
    ).toMatchObject({ told: ServerAlertCondition.Failing });

    sent = [];
    await behindAt(later(5), BEHIND);

    expect(sent).toEqual([]);
  });

  test("while no global probe reports, only that is said", async () => {
    await behindAt(NOW, []);

    await behindAt(later(5), [], { total: 2, reporting: 0 });

    // One message, by push, SMS and email: none of it about probes behind.
    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["push", "sms", "email"]);
    for (const one of sent) {
      expect(one.text).toContain("No global probe of oneuptime.acme.io");
      expect(one.text).not.toContain("behind");
      expect(one.text).not.toContain("keep up");
    }
  });

  test("a read of the probes behind that fails tells nothing of them, changes nothing, and stops nothing else", async () => {
    await behindAt(NOW, []);
    readBehind.mockRejectedValue(new Error("statement timeout") as never);

    await expect(
      runAt(
        later(5),
        standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
      ),
    ).resolves.toBeUndefined();

    // Email stopping is still told, by push and SMS.
    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["push", "sms"]);
    expect(
      (stored.serverAlertState as JSONObject)[
        ServerAlertSubject.GlobalProbesBehind
      ],
    ).toMatchObject({ told: ServerAlertCondition.Working });
  });

  test("OneUptime Cloud says nothing of it until its operator chooses", async () => {
    flags.billingEnabled = true;
    stored.serverAlertPhoneNumber = undefined;

    await behindAt(NOW, []);
    await behindAt(later(5), BEHIND);

    expect(sent).toEqual([]);
  });
});

describe("the alarm in the server log", () => {
  // Behind since ten minutes before NOW.
  const BEHIND: Array<InstallationHealthProbeBehind> = [
    {
      id: "11111111-1111-4111-8111-111111111111",
      name: "Probe-1",
      since: "2026-11-18T09:50:00.000Z",
      work: ProbeBehindWork.MonitorChecks,
    },
  ];

  function alarmLines(): Array<Array<unknown>> {
    return (logger.error as unknown as jest.Mock).mock.calls.filter(
      (call: Array<unknown>): boolean => {
        return String(call[0]).startsWith(PROBE_ALARM_LOG_PREFIX);
      },
    );
  }

  test("a global probe behind for minutes raises it at every run, saying how master admins are told", async () => {
    readBehind.mockResolvedValue(BEHIND as never);

    await runAt(NOW, standing());
    await runAt(later(5), standing());

    const lines: Array<Array<unknown>> = alarmLines();
    expect(lines).toHaveLength(2);
    expect(String(lines[0]![0])).toContain(
      "Probe alarm: a global probe has been behind for 5 minutes or more: Probe-1 on monitor checks since 2026-11-18T09:50:00.000Z.",
    );
    expect(String(lines[0]![0])).toContain(
      "Master admins are told by push, SMS, the Admin Notification Email, their own email when nothing else takes it (Outage Notifications).",
    );
    expect(lines[0]![1]).toEqual({
      [PROBE_ALARM_ATTRIBUTE_KEY]: ProbeAlarm.GlobalProbesBehind,
    });
  });

  test("OneUptime Cloud with no channel chosen tells nobody, and the alarm says so", async () => {
    flags.billingEnabled = true;
    stored.serverAlertPhoneNumber = undefined;
    readBehind.mockResolvedValue([] as never);
    await runAt(NOW, standing());

    readBehind.mockResolvedValue(BEHIND as never);
    await runAt(later(5), standing());

    expect(sent).toEqual([]);
    const lines: Array<Array<unknown>> = alarmLines();
    expect(lines).toHaveLength(1);
    expect(String(lines[0]![0])).toContain(
      "No master admin is told: no Outage Notifications channel can carry it. Turn one on in the Admin Dashboard, under Settings > Emails.",
    );
  });

  test("behind for less than five minutes, or not at all, raises nothing", async () => {
    readBehind.mockResolvedValue([
      { ...BEHIND[0]!, since: "2026-11-18T09:56:00.000Z" },
    ] as never);
    await runAt(NOW, standing());

    readBehind.mockResolvedValue([] as never);
    await runAt(later(5), standing());

    expect(alarmLines()).toEqual([]);
  });

  test("a read of the probes behind that fails raises nothing", async () => {
    readBehind.mockRejectedValue(new Error("statement timeout") as never);

    await runAt(NOW, standing());

    expect(alarmLines()).toEqual([]);
  });
});

describe("where it goes", () => {
  test("a master admin who turned push off gets no push", async () => {
    stored.isServerAlertPushOn = false;

    await runAt(NOW, standing());
    await runAt(
      later(5),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );

    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["sms"]);
  });

  test("OneUptime Cloud sends nothing until its operator chooses", async () => {
    flags.billingEnabled = true;
    stored.serverAlertPhoneNumber = undefined;

    await runAt(NOW, standing());
    await runAt(later(5), standing({}, { total: 2, reporting: 0 }));

    expect(sent).toEqual([]);
  });

  test("the pushes go to the master admins' own devices, and nobody else's", async () => {
    const admin: User = new User();
    admin.id = ObjectID.generate();

    (UserService.findBy as unknown as jest.Mock).mockResolvedValue([
      admin,
    ] as never);

    const device: UserPush = new UserPush();
    device.deviceToken = "ExponentPushToken[admin-phone]";
    device.deviceType = PushDeviceType.iOS;
    device.deviceName = "Admin's phone";

    (UserPushService.findBy as unknown as jest.Mock).mockResolvedValue([
      device,
      device,
    ] as never);
    (
      PushNotificationService.sendPushNotification as unknown as jest.Mock
    ).mockResolvedValue(undefined as never);

    expect(
      await SERVER_ALERT_SENDERS.push({
        title: "Email from oneuptime.acme.io stopped working",
        body: "…",
        tag: "server-alert-email",
      }),
    ).toBe(true);

    expect(
      (UserService.findBy as unknown as jest.Mock).mock.calls[0]![0],
    ).toMatchObject({ query: { isMasterAdmin: true } });
    expect(
      JSON.stringify(
        (UserPushService.findBy as unknown as jest.Mock).mock.calls[0]![0],
      ),
    ).toContain(admin.id!.toString());

    const push: Array<unknown> = (
      PushNotificationService.sendPushNotification as unknown as jest.Mock
    ).mock.calls[0]! as Array<unknown>;

    // One device, once, however many rows name it.
    expect((push[0] as { devices: Array<unknown> }).devices).toHaveLength(1);
    // Tapped, it opens OneUptime Health, not /admin's Users (#12790).
    expect(
      (push[0] as { message: { clickAction?: string } }).message.clickAction,
    ).toBe("/admin/health");
  });

  test("with no master admin, nobody gets a push", async () => {
    (UserService.findBy as unknown as jest.Mock).mockResolvedValue([] as never);

    expect(
      await SERVER_ALERT_SENDERS.push({ title: "t", body: "b", tag: "x" }),
    ).toBe(false);
    expect(UserPushService.findBy).not.toHaveBeenCalled();
    expect(PushNotificationService.sendPushNotification).not.toHaveBeenCalled();
  });
});

describe("Day 2 cluster outage alerts (#12025)", () => {
  const HEALTHY_CLUSTER: ServerAlertClusterSignals = {
    valkeyPressure: { isFailing: false },
    postgresConnections: {
      isFailing: false,
      activeConnections: 25,
      maxConnections: 100,
      utilizationPercent: 25,
    },
    clickhouseBackpressure: { isFailing: false },
  };

  test("Valkey pressure, PostgreSQL connection saturation, and ClickHouse backpressure transition alerts and recover on the next run", async () => {
    getAnswer.mockResolvedValue(standing() as never);
    readBehind.mockResolvedValue([] as never);

    // First look only notes baseline healthy state; sends nothing.
    await tellMasterAdmins({
      now: NOW,
      senders,
      clusterSignals: HEALTHY_CLUSTER,
    });
    expect(sent).toEqual([]);
    expect(
      stored.serverAlertState?.[ServerAlertSubject.ValkeyPressure],
    ).toEqual({
      told: ServerAlertCondition.Working,
      toldAt: null,
      triedAt: null,
    });

    // Five minutes later, all three critical cluster signals fire.
    await tellMasterAdmins({
      now: later(5),
      senders,
      clusterSignals: {
        valkeyPressure: {
          isFailing: true,
          instance: "Queue Valkey",
          reason: "memory is at 95% of its limit",
        },
        postgresConnections: {
          isFailing: true,
          activeConnections: 94,
          maxConnections: 100,
          utilizationPercent: 94,
        },
        clickhouseBackpressure: { isFailing: true },
      },
    });

    // 3 subjects x 3 channels (Push, SMS, Email) = 9 notifications.
    expect(sent).toHaveLength(9);
    const titles: Array<string> = sent
      .filter((item: Sent): boolean => {
        return item.channel === "push";
      })
      .map((item: Sent): string => {
        return item.title || "";
      });
    expect(titles).toEqual([
      "Queue Valkey on oneuptime.acme.io is under pressure",
      "PostgreSQL connections on oneuptime.acme.io are nearly full",
      "ClickHouse on oneuptime.acme.io is refusing telemetry inserts",
    ]);

    // Staying failing 5 minutes later sends nothing and writes nothing.
    sent = [];
    updateOneById.mockClear();
    await tellMasterAdmins({
      now: later(10),
      senders,
      clusterSignals: {
        valkeyPressure: { isFailing: true, instance: "Queue Valkey" },
        postgresConnections: { isFailing: true },
        clickhouseBackpressure: { isFailing: true },
      },
    });
    expect(sent).toEqual([]);
    expect(updateOneById).not.toHaveBeenCalled();

    // Recovering within the hour is sent for all three subjects on that run (#13065).
    await tellMasterAdmins({
      now: later(30),
      senders,
      clusterSignals: HEALTHY_CLUSTER,
    });
    expect(sent).toHaveLength(9);
    const recoveryTitles: Array<string> = sent
      .filter((item: Sent): boolean => {
        return item.channel === "push";
      })
      .map((item: Sent): string => {
        return item.title || "";
      });
    expect(recoveryTitles).toEqual([
      "Valkey on oneuptime.acme.io is healthy again",
      "PostgreSQL connections on oneuptime.acme.io are healthy again",
      "ClickHouse on oneuptime.acme.io is accepting telemetry inserts again",
    ]);
  });

  /*
   * #12784: no server takes the jobs of paging, notifications and the
   * scheduled jobs. Told once, by every channel master admins chose;
   * working again told once more, on the next run after that (#13065).
   */
  test("background work that stops is told once, and its coming back once more", async () => {
    getAnswer.mockResolvedValue(standing() as never);
    readBehind.mockResolvedValue([] as never);

    const working: ServerAlertClusterSignals = {
      backgroundWork: { isFailing: false, withoutWorkers: [], overdue: null },
    };
    const stopped: ServerAlertClusterSignals = {
      backgroundWork: {
        isFailing: true,
        withoutWorkers: ["WorkerCritical", "WorkerNotifications", "Worker"],
        overdue: null,
      },
    };
    const pushTitles: () => Array<string> = (): Array<string> => {
      return sent
        .filter((item: Sent): boolean => {
          return item.channel === "push";
        })
        .map((item: Sent): string => {
          return item.title || "";
        });
    };

    await tellMasterAdmins({ now: NOW, senders, clusterSignals: working });
    expect(sent).toEqual([]);

    await tellMasterAdmins({
      now: later(5),
      senders,
      clusterSignals: stopped,
    });
    expect(sent).toHaveLength(3);
    expect(pushTitles()).toEqual([
      "Background work on oneuptime.acme.io stopped",
    ]);

    // Still stopped: nothing more.
    sent = [];
    await tellMasterAdmins({
      now: later(10),
      senders,
      clusterSignals: stopped,
    });
    expect(sent).toEqual([]);

    await tellMasterAdmins({
      now: new Date(later(5).getTime() + SERVER_ALERT_MIN_INTERVAL_MS),
      senders,
      clusterSignals: working,
    });
    expect(pushTitles()).toEqual([
      "Background work on oneuptime.acme.io runs again",
    ]);
  });

  test("when Valkey and PostgreSQL are disconnected, default cluster readers return null without throwing or writing", async () => {
    getAnswer.mockResolvedValue(standing() as never);
    readBehind.mockResolvedValue([] as never);

    // Seed already-known Email/GlobalProbes/GlobalProbesBehind working state.
    await tellMasterAdmins({ now: NOW, senders });
    sent = [];
    updateOneById.mockClear();

    // Second run with no datastores connected: no cluster keys written, no alerts sent.
    await tellMasterAdmins({ now: later(5), senders });
    expect(sent).toEqual([]);
    expect(updateOneById).not.toHaveBeenCalled();
    expect(
      stored.serverAlertState?.[ServerAlertSubject.ValkeyPressure],
    ).toBeUndefined();
    expect(
      stored.serverAlertState?.[ServerAlertSubject.PostgresConnections],
    ).toBeUndefined();
    expect(
      stored.serverAlertState?.[ServerAlertSubject.ClickhouseBackpressure],
    ).toBeUndefined();
    // ClickHouse's disks are not read either: nothing is said of them.
    expect(
      stored.serverAlertState?.[ServerAlertSubject.ClickhouseDisk],
    ).toBeUndefined();
  });

  test("ClickHouse's disk almost full is told by push, SMS and email, and room again after the hour (#12783)", async () => {
    getAnswer.mockResolvedValue(standing() as never);
    readBehind.mockResolvedValue([] as never);

    const diskAt: (percent: number) => ServerAlertClusterSignals = (
      percent: number,
    ): ServerAlertClusterSignals => {
      return {
        ...HEALTHY_CLUSTER,
        clickhouseDisk: {
          isFailing: percent >= 90,
          host: "chi-oneuptime-0-0",
          diskName: "default",
          percent,
          criticalPercent: 90,
        },
      };
    };

    // The first look notes it has room.
    await tellMasterAdmins({ now: NOW, senders, clusterSignals: diskAt(70) });
    expect(sent).toEqual([]);

    await tellMasterAdmins({
      now: later(5),
      senders,
      clusterSignals: diskAt(91.4),
    });

    expect(
      sent.map((item: Sent): string => {
        return item.channel;
      }),
    ).toEqual(["push", "sms", "email"]);
    expect(sent[0]!.title).toBe(
      "ClickHouse's disk on oneuptime.acme.io is almost full",
    );
    expect(sent[0]!.text).toBe(
      "ClickHouse's disk default on chi-oneuptime-0-0 is 91% full. Once it is full, ClickHouse stops saving telemetry. See OneUptime Health: http://oneuptime.acme.io/admin/health",
    );

    sent = [];
    await tellMasterAdmins({
      now: new Date(later(5).getTime() + SERVER_ALERT_MIN_INTERVAL_MS),
      senders,
      clusterSignals: diskAt(60),
    });

    expect(sent).toHaveLength(3);
    expect(sent[0]!.title).toBe(
      "ClickHouse's disk on oneuptime.acme.io has room again",
    );
  });
});

/*
 * #12943: a custom channel that stops delivering pages, read as OneUptime
 * Health reads it (CustomChannelHealthReader), is told like every subject.
 */
describe("a custom channel that stops delivering", () => {
  const channel: (delivered: boolean) => CustomChannelHealthFact = (
    delivered: boolean,
  ): CustomChannelHealthFact => {
    return CustomChannelHealthUtil.getFact({
      id: "c4a10000-0000-4000-8000-000000000001",
      name: "CorpoApp",
      pagesEveryone: true,
      deliveryHealth: CustomChannelHealthUtil.toJSON(
        CustomChannelHealthUtil.withOutcome(
          CustomChannelHealthUtil.readEntry(null),
          delivered
            ? { isDelivered: true }
            : {
                isDelivered: false,
                failure: CustomChannelFailure.HttpStatus,
                statusCode: 503,
                attempts: 3,
              },
          NOW,
        ),
      ),
    });
  };

  test("is told by push, SMS and the Admin Notification Email, naming the channel and why, never its URL", async () => {
    readCustomChannels.mockResolvedValue([channel(true)] as never);
    await runAt(NOW, standing());

    expect(sent).toEqual([]);
    expect(
      stored.serverAlertState?.[ServerAlertSubject.CustomChannels],
    ).toEqual({
      told: ServerAlertCondition.Working,
      toldAt: null,
      triedAt: null,
    });

    readCustomChannels.mockResolvedValue([channel(false)] as never);
    await runAt(later(5), standing());

    expect(
      sent.map((item: Sent): string => {
        return item.channel;
      }),
    ).toEqual(["push", "sms", "email"]);
    expect(sent[0]!.title).toBe(
      "Custom channel CorpoApp of oneuptime.acme.io stopped delivering pages",
    );
    expect(sent[1]!.text).toBe(
      "Custom channel CorpoApp of oneuptime.acme.io stopped delivering pages (HTTP 503). It pages everyone, so on-call pages may not reach people. See it in the Admin Dashboard, under Settings > Custom Channels.",
    );
    expect(
      (
        stored.serverAlertState?.[ServerAlertSubject.CustomChannels] as
          | JSONObject
          | undefined
      )?.["told"],
    ).toBe(ServerAlertCondition.Failing);
  });

  test("a read that fails, or custom channels not active, tells nothing of them and changes nothing", async () => {
    readCustomChannels.mockResolvedValue([channel(false)] as never);
    await runAt(NOW, standing());
    sent = [];
    updateOneById.mockClear();

    readCustomChannels.mockRejectedValue(
      new Error("database is away") as never,
    );
    await runAt(later(70), standing());

    readCustomChannels.mockResolvedValue(null as never);
    await runAt(later(140), standing());

    expect(sent).toEqual([]);
    expect(updateOneById).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledWith(
      "Could not read how the custom channels' pages go; master admins are told nothing of them this time.",
    );
  });
});

/*
 * #13056: the server's own Slack and Microsoft Teams apps, read as
 * OneUptime Health reads them (WorkspaceAppHealthStatus), are told like
 * every subject: here the Teams app, whose client secret expired after it
 * signed in.
 */
describe("the server's Microsoft Teams app that stops working", () => {
  const TEAMS_SETTINGS: Array<WorkspaceAppSetting> = [
    "MICROSOFT_TEAMS_APP_CLIENT_ID",
    "MICROSOFT_TEAMS_APP_CLIENT_SECRET",
    "MICROSOFT_TEAMS_APP_TENANT_ID",
  ].map((name: string): WorkspaceAppSetting => {
    return { name: name, isSet: true };
  });

  const teams: (entry: MicrosoftTeamsAppHealthEntry) => WorkspaceAppStatus = (
    entry: MicrosoftTeamsAppHealthEntry,
  ): WorkspaceAppStatus => {
    return WorkspaceAppHealthUtil.getMicrosoftTeamsStatus({
      settings: TEAMS_SETTINGS,
      entry: entry,
      clientId: "3f1a8c52-7d0e-4b9a-9d61-2c4b5e6f7a80",
    });
  };

  const signedIn: MicrosoftTeamsAppHealthEntry =
    WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
      WorkspaceAppHealthUtil.readMicrosoftTeamsEntry(null),
      { isSignedIn: true },
      NOW,
    );

  const expired: MicrosoftTeamsAppHealthEntry =
    WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
      signedIn,
      {
        isSignedIn: false,
        error: {
          isRefusal: true,
          problem: WorkspaceAppProblem.SecretExpired,
          code: "AADSTS7000222",
          description: "The provided client secret keys are expired.",
          detail: null,
        },
      },
      later(3),
    );

  test("is told by push, SMS and the Admin Notification Email when its client secret expired, in OneUptime's words, and once more when it works again", async () => {
    readWorkspaceApps.mockResolvedValue([teams(signedIn)] as never);
    await runAt(NOW, standing());

    expect(sent).toEqual([]);
    expect(
      stored.serverAlertState?.[ServerAlertSubject.MicrosoftTeamsApp],
    ).toEqual({
      told: ServerAlertCondition.Working,
      toldAt: null,
      triedAt: null,
    });

    readWorkspaceApps.mockResolvedValue([teams(expired)] as never);
    await runAt(later(5), standing());

    expect(
      sent.map((item: Sent): string => {
        return item.channel;
      }),
    ).toEqual(["push", "sms", "email"]);
    expect(sent[0]!.title).toBe(
      "The Microsoft Teams app of oneuptime.acme.io stopped working",
    );
    expect(sent[1]!.text).toBe(
      "The Microsoft Teams app of oneuptime.acme.io stopped working: its client secret expired. See OneUptime Health: http://oneuptime.acme.io/admin/health",
    );

    // Never Microsoft's own answer.
    for (const item of sent) {
      expect(item.text).not.toContain("AADSTS");
      expect(item.text).not.toContain("client secret keys");
    }

    sent = [];
    readWorkspaceApps.mockResolvedValue([
      teams(
        WorkspaceAppHealthUtil.withMicrosoftTeamsSignIn(
          expired,
          { isSignedIn: true },
          later(8),
        ),
      ),
    ] as never);
    await runAt(later(10), standing());

    expect(
      sent.map((item: Sent): string => {
        return item.channel;
      }),
    ).toEqual(["push", "sms", "email"]);
    expect(sent[0]!.title).toBe(
      "The Microsoft Teams app of oneuptime.acme.io works again",
    );
    expect(
      (
        stored.serverAlertState?.[ServerAlertSubject.MicrosoftTeamsApp] as
          | JSONObject
          | undefined
      )?.["told"],
    ).toBe(ServerAlertCondition.Working);
  });

  test("a read that fails tells nothing of the apps and changes nothing", async () => {
    readWorkspaceApps.mockResolvedValue([teams(expired)] as never);
    await runAt(NOW, standing());
    sent = [];
    updateOneById.mockClear();

    readWorkspaceApps.mockRejectedValue(new Error("database is away") as never);
    await runAt(later(70), standing());

    expect(sent).toEqual([]);
    expect(updateOneById).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledWith(
      "Could not read where the server's Slack and Microsoft Teams apps stand; master admins are told nothing of them this time.",
    );
  });
});

/*
 * #12938: the server's own SMS, calls and push are subjects as email is.
 * A wrong auth token after SMS has worked is told by push and the Admin
 * Notification Email - never by SMS - with Twilio's code and what it
 * means, never Twilio's own words; and once more when an SMS goes out
 * again.
 */
describe("the server's SMS that stops working", () => {
  function smsFailing(): ServerSendingStatusAnswer {
    const answer: ServerSendingStatusAnswer = standing();

    answer.channels = answer.channels.map(
      (status: ServerChannelStatus): ServerChannelStatus => {
        return status.channel === ServerSendingChannel.SMS
          ? ({
              ...status,
              state: ServerSendingState.Failing,
              failingSince: later(4).toISOString(),
              lastFailure: "Authenticate (Twilio error 20003)",
            } as ServerChannelStatus)
          : status;
      },
    );

    return answer;
  }

  test("is told by push and the Admin Notification Email, never by SMS, with Twilio's code", async () => {
    await runAt(NOW, standing());
    sent = [];

    await runAt(later(5), smsFailing());

    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["push", "email"]);
    expect(sent[1]).toMatchObject({ to: "ops@example.test" });
    expect(sent[1]!.title).toBe("SMS from oneuptime.acme.io stopped working");
    expect(sent[1]!.text).toContain(
      "Twilio error 20003: Twilio did not accept the account's credentials.",
    );
    expect(sent[1]!.text).not.toContain("Authenticate");
    expect(
      (
        stored.serverAlertState?.[ServerAlertSubject.SMS] as
          | JSONObject
          | undefined
      )?.["told"],
    ).toBe(ServerAlertCondition.Failing);

    // An SMS goes out again: told once the hour is over, never by SMS.
    sent = [];
    await runAt(later(5 + SERVER_ALERT_MIN_INTERVAL_MS / 60000), standing());

    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["push", "email"]);
    expect(sent[0]!.title).toBe("SMS from oneuptime.acme.io works again");
  });

  test("WhatsApp and Telegram that could not be read say nothing of them", async () => {
    await runAt(NOW, standing());

    expect(
      stored.serverAlertState?.[ServerAlertSubject.WhatsApp],
    ).toBeUndefined();
    expect(logger.warn).toHaveBeenCalledWith(
      "Could not read where WhatsApp and Telegram stand; master admins are told nothing of them this time.",
    );
  });
});

/*
 * #12787: on a new server push reaches no device - no master admin has
 * signed in to the OneUptime app - no number is texted, and the Admin
 * Notification Email is empty: a probe falling behind, or Valkey running
 * out of memory, told nobody. While the server's email works, each master
 * admin's own email now carries what nothing they chose took, as the
 * capacity emails do - but not what a capacity email said already - and
 * the log says when nobody would be told that the server's email stopped.
 */
describe("master admins' own email, when nothing they chose takes it", () => {
  const BEHIND: Array<InstallationHealthProbeBehind> = [
    {
      id: "11111111-1111-4111-8111-111111111111",
      name: "Probe-1",
      since: "2026-11-18T09:50:00.000Z",
      work: ProbeBehindWork.MonitorChecks,
    },
  ];

  const VALKEY_FULL: ServerAlertClusterSignals = {
    valkeyPressure: {
      isFailing: true,
      instance: "Valkey",
      reason: "memory is at 95% of its limit",
    },
  };

  function masterAdmins(...emails: Array<string | null>): void {
    (UserService.findBy as unknown as jest.Mock).mockResolvedValue(
      emails.map((email: string | null): User => {
        const admin: User = new User();
        admin.id = ObjectID.generate();

        if (email) {
          admin.email = new Email(email);
        }

        return admin;
      }) as never,
    );
  }

  function channels(): Array<string> {
    return sent.map((one: Sent): string => {
      return `${one.channel}${one.to ? ` ${one.to}` : ""}`;
    });
  }

  beforeEach(() => {
    // A new server: push on, but it reaches no device; no number, no address.
    stored.serverAlertPhoneNumber = undefined;
    stored.adminNotificationEmail = undefined;
    refusing.add("push");
    masterAdmins("ada@example.test", "grace@example.test", null);
    forgetReachLogged();
  });

  test("a probe falling behind emails every master admin at their own address", async () => {
    readBehind.mockResolvedValue([] as never);
    await runAt(NOW, standing());

    readBehind.mockResolvedValue(BEHIND as never);
    await runAt(later(5), standing());

    expect(channels()).toEqual([
      "email ada@example.test",
      "email grace@example.test",
    ]);
    expect(sent[0]!.title).toBe(
      "Global probe Probe-1 of oneuptime.acme.io is behind",
    );
    expect(
      (stored.serverAlertState as JSONObject)[
        ServerAlertSubject.GlobalProbesBehind
      ],
    ).toMatchObject({ told: ServerAlertCondition.Failing });
  });

  test("a Valkey memory breach emails every master admin, once", async () => {
    jest
      .spyOn(CapacityEmailCoverage, "isToldByCapacityEmail")
      .mockResolvedValue(false);
    getAnswer.mockResolvedValue(standing() as never);

    await tellMasterAdmins({
      now: NOW,
      senders,
      clusterSignals: { valkeyPressure: { isFailing: false } },
    });
    await tellMasterAdmins({
      now: later(5),
      senders,
      clusterSignals: VALKEY_FULL,
    });

    expect(channels()).toEqual([
      "email ada@example.test",
      "email grace@example.test",
    ]);
    expect(sent[0]!.title).toBe(
      "Valkey on oneuptime.acme.io is under pressure",
    );

    sent = [];
    await tellMasterAdmins({
      now: later(10),
      senders,
      clusterSignals: VALKEY_FULL,
    });

    expect(sent).toEqual([]);
  });

  test("not again when the capacity email said it already: one message to each master admin", async () => {
    const isTold: SpyInstance<
      typeof CapacityEmailCoverage.isToldByCapacityEmail
    > = jest
      .spyOn(CapacityEmailCoverage, "isToldByCapacityEmail")
      .mockResolvedValue(true);
    getAnswer.mockResolvedValue(standing() as never);

    await tellMasterAdmins({
      now: NOW,
      senders,
      clusterSignals: { valkeyPressure: { isFailing: false } },
    });
    await tellMasterAdmins({
      now: later(5),
      senders,
      clusterSignals: VALKEY_FULL,
    });

    expect(sent).toEqual([]);
    expect(isTold).toHaveBeenCalledWith({
      subject: ServerAlertSubject.ValkeyPressure,
      condition: ServerAlertCondition.Failing,
      now: later(5),
    });
    // Told, as the capacity email told it: not tried again an hour on.
    expect(
      (stored.serverAlertState as JSONObject)[
        ServerAlertSubject.ValkeyPressure
      ],
    ).toMatchObject({ told: ServerAlertCondition.Failing });

    /*
     * A day on and under pressure still, the reminder is emailed to each
     * of them (#12788): the capacity email said it once, when it began.
     */
    const dayOn: Date = new Date(later(5).getTime() + SERVER_ALERT_REMINDER_MS);

    await tellMasterAdmins({
      now: dayOn,
      senders,
      clusterSignals: VALKEY_FULL,
    });

    expect(channels()).toEqual([
      "email ada@example.test",
      "email grace@example.test",
    ]);
    expect(sent[0]!.title).toBe(
      "Still, after 24 hours: Valkey on oneuptime.acme.io is under pressure",
    );
    expect(isTold).toHaveBeenCalledTimes(1);
  });

  test("not when a way master admins chose took it", async () => {
    refusing.delete("push");

    readBehind.mockResolvedValue([] as never);
    await runAt(NOW, standing());

    readBehind.mockResolvedValue(BEHIND as never);
    await runAt(later(5), standing());

    expect(channels()).toEqual(["push"]);
  });

  test("never to say that email stopped, nor while it cannot send", async () => {
    await runAt(NOW, standing());
    await runAt(
      later(5),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );

    expect(sent).toEqual([]);

    readBehind.mockResolvedValue(BEHIND as never);
    await runAt(
      later(10),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );

    expect(sent).toEqual([]);
  });

  test("OneUptime Cloud sends none until its operator chooses", async () => {
    flags.billingEnabled = true;

    readBehind.mockResolvedValue([] as never);
    await runAt(NOW, standing());

    readBehind.mockResolvedValue(BEHIND as never);
    await runAt(later(5), standing());

    expect(sent).toEqual([]);
  });

  test("the log says when nobody would be told that email stopped, an hour apart", async () => {
    function noticed(): number {
      return (logger.warn as unknown as jest.Mock).mock.calls.filter(
        (call: Array<unknown>): boolean => {
          return (
            String(call[0]).startsWith(
              "Outage notifications reach nobody when this server's email stops working",
            ) && call[1] === OPERATOR_NOTICE
          );
        },
      ).length;
    }

    await runAt(NOW, standing());
    expect(noticed()).toBe(1);

    await runAt(later(5), standing());
    expect(noticed()).toBe(1);

    await runAt(later(65), standing());
    expect(noticed()).toBe(2);

    // A number to text reaches someone: nothing to say.
    stored.serverAlertPhoneNumber = new Phone("+15550100");
    await runAt(later(130), standing());
    expect(noticed()).toBe(2);
  });
});

/*
 * #12788: the server's backups, read as the server setup checklist's
 * Backups step reads them, and what OneUptime Health finds to fix, read
 * from the findings' record, are told as every subject is: once when they
 * fail, once when they work again, through the channels master admins
 * chose. What was told of each finding is kept beside the subjects'.
 */
describe("backups, and what OneUptime Health finds to fix (#12788)", () => {
  const BACKED_UP: ServerAlertBackupsSignal = {
    isFailing: false,
    isStale: false,
    reason: null,
    lastBackupAt: "2026-11-18T02:00:00.000Z",
    isConfirmed: false,
  };

  const BACKUP_FAILED: ServerAlertBackupsSignal = {
    isFailing: true,
    isStale: false,
    reason: "The last backup failed: pg_dump could not connect to PostgreSQL.",
    lastBackupAt: "2026-11-18T09:30:00.000Z",
    isConfirmed: false,
  };

  const OPENED_AT: string = "2026-11-18T09:30:00.000Z";

  // A fix-level finding's period, last seen by the check at `seenAt`.
  function findingPeriod(data: {
    key: string;
    kind: string;
    title: string;
    sentence: string;
    seenAt: Date;
    closedAt?: Date | undefined;
  }): InstallationHealthHistoryPeriod {
    const finding: InstallationHealthFinding = {
      id: data.key,
      level: InstallationHealthLevel.Fix,
      title: data.title,
      words: "",
      fix: null,
      values: {},
      adminPath: null,
      guidePath: null,
      sentence: data.sentence,
      fixSentence: null,
    };
    const closedAt: string | null = data.closedAt
      ? data.closedAt.toISOString()
      : null;

    return {
      findingKey: data.key,
      kind: data.kind,
      level: InstallationHealthLevel.Fix,
      lastLevel: InstallationHealthLevel.Fix,
      openedAt: OPENED_AT,
      lastSeenAt: data.seenAt.toISOString(),
      clearedAt: closedAt,
      closedAt: closedAt,
      checkCount: 3,
      finding: finding,
      worstFinding: finding,
    };
  }

  function migrationFailed(
    seenAt: Date,
    closedAt?: Date | undefined,
  ): InstallationHealthHistoryPeriod {
    return findingPeriod({
      key: "migration-failed",
      kind: "migration-failed",
      title: "Database migrations",
      sentence:
        "The migration AddMonitorIndex failed: OneUptime may not work as it should.",
      seenAt: seenAt,
      closedAt: closedAt,
    });
  }

  function queueBehind(seenAt: Date): InstallationHealthHistoryPeriod {
    return findingPeriod({
      key: "queue-backlog-paging",
      kind: "queue-backlog",
      title: "Paging queue",
      sentence: "Paging is 12 minutes behind.",
      seenAt: seenAt,
    });
  }

  function channels(): Array<string> {
    return sent.map((one: Sent): string => {
      return `${one.channel}${one.to ? ` ${one.to}` : ""}`;
    });
  }

  function pushTitles(): Array<string> {
    return sent
      .filter((one: Sent): boolean => {
        return one.channel === "push";
      })
      .map((one: Sent): string => {
        return one.title || "";
      });
  }

  function toldOfFindings(): JSONObject | undefined {
    return (stored.serverAlertState as JSONObject | undefined)?.[
      FINDING_ALERTS_STATE_KEY
    ] as JSONObject | undefined;
  }

  function masterAdmins(...emails: Array<string>): void {
    (UserService.findBy as unknown as jest.Mock).mockResolvedValue(
      emails.map((email: string): User => {
        const admin: User = new User();
        admin.id = ObjectID.generate();
        admin.email = new Email(email);
        return admin;
      }) as never,
    );
  }

  test("a backup that fails is told once, naming why, and backups that work again once more", async () => {
    readBackupsSignal.mockResolvedValue(BACKED_UP as never);
    await runAt(NOW, standing());

    // The first look only notes backups that work.
    expect(sent).toEqual([]);
    expect(readBackupsSignal).toHaveBeenCalledWith({
      config: expect.objectContaining({
        serverAlertPhoneNumber: stored.serverAlertPhoneNumber,
      }),
      now: NOW,
    });

    readBackupsSignal.mockResolvedValue(BACKUP_FAILED as never);
    await runAt(later(5), standing());

    expect(channels()).toEqual([
      "push",
      "sms +15550100",
      "email ops@example.test",
    ]);
    expect(sent[0]).toEqual({
      channel: "push",
      title: "Backups of oneuptime.acme.io are failing",
      text: "On oneuptime.acme.io: The last backup failed: pg_dump could not connect to PostgreSQL. See Server Setup in the Admin Dashboard.",
      clickAction: "/admin/health",
    });

    // Failing still: nothing more.
    sent = [];
    await runAt(later(10), standing());
    expect(sent).toEqual([]);

    // Backed up again, once the hour of the last message is over.
    readBackupsSignal.mockResolvedValue({
      ...BACKED_UP,
      lastBackupAt: later(60).toISOString(),
    } as never);
    await runAt(
      new Date(later(5).getTime() + SERVER_ALERT_MIN_INTERVAL_MS),
      standing(),
    );

    expect(pushTitles()).toEqual(["Backups of oneuptime.acme.io work again"]);
    expect(sent[0]!.text).toBe(
      "A backup of oneuptime.acme.io finished 5 minutes ago.",
    );
  });

  test("backups never set up, or that cannot be read, say nothing and stop nothing else", async () => {
    // Never set up: the step's Warn says it, to whoever opens it.
    await runAt(NOW, standing());

    readBackupsSignal.mockRejectedValue(new Error("statement timeout"));
    await runAt(
      later(5),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );

    expect(channels()).toEqual(["push", "sms +15550100"]);
    expect(
      (stored.serverAlertState as JSONObject)[ServerAlertSubject.Backups],
    ).toBeUndefined();
  });

  /*
   * #13089: the Enterprise Edition's scheduled backups that stop making
   * backups are told once they stop, with why, and once more when backups
   * work again. Turned off by a master admin, they are told once, and not
   * a day on: one of them chose it. The license, or a schedule that runs
   * late, is told a day on too, as anything that stays stopped is.
   */
  test.each<[ServerSetupBackupScheduleStop, string, boolean]>([
    [
      ServerSetupBackupScheduleStop.Unlicensed,
      "Scheduled backups of oneuptime.acme.io stopped: the license no longer includes backups. The last one finished 8 hours ago. See Server Setup in the Admin Dashboard.",
      true,
    ],
    [
      ServerSetupBackupScheduleStop.TurnedOff,
      "Scheduled backups of oneuptime.acme.io were turned off. The last one finished 8 hours ago. See Server Setup in the Admin Dashboard.",
      false,
    ],
    [
      ServerSetupBackupScheduleStop.Late,
      "The last scheduled backup of oneuptime.acme.io finished 8 hours ago, longer ago than its schedule allows. See Server Setup in the Admin Dashboard.",
      true,
    ],
  ])(
    "scheduled backups that stopped (%s) are told with why",
    async (
      stop: ServerSetupBackupScheduleStop,
      text: string,
      isRemindedDaily: boolean,
    ) => {
      readBackupsSignal.mockResolvedValue(BACKED_UP as never);
      await runAt(NOW, standing());
      expect(sent).toEqual([]);

      readBackupsSignal.mockResolvedValue({
        ...BACKED_UP,
        isFailing: true,
        isStale: true,
        scheduleStop: stop,
      } as never);
      await runAt(later(5), standing());

      expect(channels()).toEqual([
        "push",
        "sms +15550100",
        "email ops@example.test",
      ]);
      expect(sent[0]).toEqual({
        channel: "push",
        title: "Backups of oneuptime.acme.io stopped",
        text: text,
        clickAction: "/admin/health",
      });
      expect(sent[1]!.text).toBe(text);

      // A day on, stopped still.
      sent = [];
      await runAt(
        new Date(later(5).getTime() + SERVER_ALERT_REMINDER_MS),
        standing(),
      );

      expect(pushTitles()).toEqual(
        isRemindedDaily
          ? ["Still, after 24 hours: Backups of oneuptime.acme.io stopped"]
          : [],
      );

      // Backed up again, or a master admin's word that it is: told once.
      sent = [];
      readBackupsSignal.mockResolvedValue({
        isFailing: false,
        isStale: false,
        reason: null,
        lastBackupAt: null,
        isConfirmed: true,
      } as never);
      await runAt(
        new Date(later(5).getTime() + 2 * SERVER_ALERT_REMINDER_MS),
        standing(),
      );

      expect(pushTitles()).toEqual(["Backups of oneuptime.acme.io work again"]);
      expect(sent[0]!.text).toBe(
        "A master admin confirmed oneuptime.acme.io is backed up.",
      );
    },
  );

  test("a finding to fix is told once it opens, and once it clears with how long it lasted, kept under findings", async () => {
    await runAt(NOW, standing());

    readFindingPeriods.mockResolvedValue([migrationFailed(later(5))] as never);
    await runAt(later(5), standing());

    expect(readFindingPeriods).toHaveBeenCalledWith(later(5));
    expect(channels()).toEqual([
      "push",
      "sms +15550100",
      "email ops@example.test",
    ]);
    /*
     * OneUptime Health's address in the words, and a tap opens the
     * finding's page - here, one with no page of its own: OneUptime
     * Health (#12790).
     */
    expect(sent[0]).toEqual({
      channel: "push",
      title: "To fix on oneuptime.acme.io: Database migrations",
      text: "On oneuptime.acme.io: The migration AddMonitorIndex failed: OneUptime may not work as it should. See OneUptime Health: http://oneuptime.acme.io/admin/health",
      clickAction: "/admin/health",
    });
    expect(toldOfFindings()).toEqual({
      "migration-failed": {
        told: ServerAlertCondition.Failing,
        openedAt: OPENED_AT,
        since: OPENED_AT,
        toldAt: later(5).toISOString(),
        triedAt: later(5).toISOString(),
      },
    });
    // The subjects' state beside it, as it was.
    expect(
      (stored.serverAlertState as JSONObject)[ServerAlertSubject.Email],
    ).toMatchObject({ told: ServerAlertCondition.Working });

    // Open still: nothing more, and nothing written.
    sent = [];
    updateOneById.mockClear();
    readFindingPeriods.mockResolvedValue([migrationFailed(later(10))] as never);
    await runAt(later(10), standing());

    expect(sent).toEqual([]);
    expect(updateOneById).not.toHaveBeenCalled();

    // Cleared: told once more, with how long it lasted.
    readFindingPeriods.mockResolvedValue([
      migrationFailed(later(65), later(70)),
    ] as never);
    await runAt(later(75), standing());

    expect(pushTitles()).toEqual([
      "No longer to fix on oneuptime.acme.io: Database migrations",
    ]);
    expect(sent[0]!.text).toBe(
      "On oneuptime.acme.io, OneUptime Health no longer finds this: Database migrations. It lasted 1 hour.",
    );
    expect(toldOfFindings()).toMatchObject({
      "migration-failed": {
        told: ServerAlertCondition.Working,
        toldAt: later(75).toISOString(),
      },
    });
  });

  test("what was told of the findings is kept when the record cannot be read, and when a subject is told", async () => {
    readFindingPeriods.mockResolvedValue([migrationFailed(NOW)] as never);
    await runAt(NOW, standing());

    const told: JSONObject | undefined = toldOfFindings();

    expect(Object.keys(told || {})).toEqual(["migration-failed"]);

    sent = [];
    readFindingPeriods.mockRejectedValue(new Error("statement timeout"));
    await runAt(
      later(5),
      standing({ [ServerSendingChannel.Email]: ServerSendingState.Failing }),
    );

    expect(channels()).toEqual(["push", "sms +15550100"]);
    expect(
      (stored.serverAlertState as JSONObject)[ServerAlertSubject.Email],
    ).toMatchObject({ told: ServerAlertCondition.Failing });
    expect(toldOfFindings()).toEqual(told);
  });

  test("not emailed to each master admin when an email of the Workers' own said it; else to each", async () => {
    // Only each master admin's own email can carry a message.
    stored.serverAlertPhoneNumber = undefined;
    stored.adminNotificationEmail = undefined;
    refusing.add("push");
    masterAdmins("ada@example.test", "grace@example.test");
    forgetReachLogged();

    const areTold: SpyInstance<
      typeof CapacityEmailCoverage.areFindingsToldByEmail
    > = jest
      .spyOn(CapacityEmailCoverage, "areFindingsToldByEmail")
      .mockResolvedValue(true);

    readFindingPeriods.mockResolvedValue([queueBehind(NOW)] as never);
    await runAt(NOW, standing());

    expect(sent).toEqual([]);
    expect(areTold).toHaveBeenCalledWith({
      kinds: ["queue-backlog"],
      condition: ServerAlertCondition.Failing,
      now: NOW,
    });
    // Told, as that email told it: not tried again an hour on.
    expect(toldOfFindings()).toMatchObject({
      "queue-backlog-paging": {
        told: ServerAlertCondition.Failing,
        toldAt: NOW.toISOString(),
      },
    });

    // One no email of the Workers' own says: each master admin's own address.
    areTold.mockResolvedValue(false);
    readFindingPeriods.mockResolvedValue([
      queueBehind(later(5)),
      migrationFailed(later(5)),
    ] as never);
    await runAt(later(5), standing());

    expect(channels()).toEqual([
      "email ada@example.test",
      "email grace@example.test",
    ]);
    expect(sent[0]!.title).toBe(
      "To fix on oneuptime.acme.io: Database migrations",
    );
    expect(areTold).toHaveBeenLastCalledWith({
      kinds: ["migration-failed"],
      condition: ServerAlertCondition.Failing,
      now: later(5),
    });

    /*
     * A day on, both open still: the reminder is emailed to each of them,
     * the queue's too - an email of the Workers' own said it once, when it
     * began, and says no reminder (#12788).
     */
    sent = [];
    areTold.mockClear();
    areTold.mockResolvedValue(true);

    const dayOn: Date = new Date(later(5).getTime() + 24 * 60 * 60 * 1000);

    readFindingPeriods.mockResolvedValue([
      queueBehind(dayOn),
      migrationFailed(dayOn),
    ] as never);
    await runAt(dayOn, standing());

    expect(channels()).toEqual([
      "email ada@example.test",
      "email grace@example.test",
    ]);
    expect(sent[0]!.title).toBe("2 things still to fix on oneuptime.acme.io");
    expect(areTold).not.toHaveBeenCalled();
  });
});
