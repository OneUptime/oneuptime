import {
  readGlobalRunnersOutage,
  ServerAlertSenders,
  tellMasterAdmins,
} from "../../FeatureSet/Workers/Jobs/ServerAlerts/TellMasterAdmins";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import GlobalProbesBehind from "Common/Server/Utils/Probe/GlobalProbesBehind";
import ProbeSchedulingFleetMetrics from "Common/Server/Utils/Probe/ProbeSchedulingFleetMetrics";
import GlobalRunnerHeartbeatsReader from "Common/Server/Utils/Runner/GlobalRunnerHeartbeatsReader";
import ServerSendingStatus from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import Email from "Common/Types/Email";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { JSONObject } from "Common/Types/JSON";
import Phone from "Common/Types/Phone";
import { BUNDLED_GLOBAL_RUNNER_ID } from "Common/Types/Runner/BundledGlobalRunner";
import {
  GlobalRunnerHeartbeat,
  GlobalRunnerHeartbeats,
  GlobalRunnersOutage,
} from "Common/Types/Runner/GlobalRunnerHeartbeats";
import RunnerOfflineEpisodeUtil, {
  RunnerOfflineEpisodeAction,
} from "Common/Types/Runner/RunnerOfflineEpisode";
import { RUNNER_ALIVE_WINDOW_IN_MINUTES } from "Common/Types/Runner/RunnerLiveStatus";
import { SERVER_ALERT_MIN_INTERVAL_MS } from "Common/Types/ServerSending/ServerAlerts";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "Common/Types/ServerSending/ServerSendingStatus";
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
 * A GLOBAL RUNNER THAT STOPS HEARTBEATING, AS THE MASTER ADMINS HEAR OF IT
 * (#12963).
 *
 * The install's own global Runner stops for six minutes and starts again.
 * Minute by minute, Workers Runner:UpdateLiveStatus marks it by the rules
 * it follows (RunnerOfflineEpisode), and every five minutes the Outage
 * Notifications job reads the marks: one notification that it is offline,
 * one that it is back on its next look after that (#13065), and nothing for
 * a stop shorter than the alive window. OneUptime Health names it while it is
 * silent, and not once it heartbeats again.
 *
 * The database, where the server stands, and the senders are stood in for.
 */

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    Host: "oneuptime.acme.io",
    IsBillingEnabled: false,
  };
});

// RunCron registers a repeatable BullMQ job at import time.
jest.mock("../../FeatureSet/Workers/Utils/Cron", () => {
  return { __esModule: true, default: jest.fn() };
});

jest.mock(
  "../../FeatureSet/Workers/Jobs/InstanceHealth/InstanceHealthLock",
  () => {
    return {
      __esModule: true,
      INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES: 15,
      INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS: 1200,
      runWithInstanceHealthLease: jest.fn(),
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

// No global probe is behind, so no alarm is raised.
jest.mock("Common/Server/Utils/Probe/GlobalProbesBehind", () => {
  return { __esModule: true, default: { read: jest.fn() } };
});

jest.mock("Common/Server/Utils/Probe/ProbeSchedulingFleetMetrics", () => {
  return {
    __esModule: true,
    default: { readWorkRefusals: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/Runner/GlobalRunnerHeartbeatsReader", () => {
  return { __esModule: true, default: { read: jest.fn() } };
});

jest.mock("Common/Server/Utils/Logger");

const MINUTE: number = 60 * 1000;
const START: Date = new Date("2026-12-04T09:00:00.000Z");

const at: (minute: number) => Date = (minute: number): Date => {
  return new Date(START.getTime() + minute * MINUTE);
};

interface Sent {
  channel: "push" | "sms" | "email";
  title?: string;
  text: string;
}

let sent: Array<Sent> = [];

const senders: ServerAlertSenders = {
  push: async (data: { title: string; body: string }): Promise<boolean> => {
    sent.push({ channel: "push", title: data.title, text: data.body });
    return true;
  },
  sms: async (data: { to: Phone; text: string }): Promise<boolean> => {
    sent.push({ channel: "sms", text: data.text });
    return true;
  },
  email: async (data: {
    to: Email;
    title: string;
    body: string;
  }): Promise<boolean> => {
    sent.push({ channel: "email", title: data.title, text: data.body });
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

// Email, SMS, calls and push work, and the global probes report.
const STANDING: ServerSendingStatusAnswer = {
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
  globalProbes: { total: 1, reporting: 1 },
};

// The install's own global Runner, as its row stands.
let runner: GlobalRunnerHeartbeat;

const readRunners: jest.Mock =
  GlobalRunnerHeartbeatsReader.read as unknown as jest.Mock;

// When silence starts at a minute: the alive window ago, with no gap.
const silentBeforeAt: (minute: number) => Date = (minute: number): Date => {
  return at(minute - RUNNER_ALIVE_WINDOW_IN_MINUTES);
};

const heartbeats: (minute: number) => GlobalRunnerHeartbeats = (
  minute: number,
): GlobalRunnerHeartbeats => {
  return {
    runners: [{ ...runner }],
    silentBefore: silentBeforeAt(minute).toISOString(),
  };
};

// Workers Runner:UpdateLiveStatus at a minute, by the rules it follows.
const updateLiveStatus: (minute: number) => void = (minute: number): void => {
  const action: RunnerOfflineEpisodeAction | null =
    RunnerOfflineEpisodeUtil.decide(
      {
        isGlobalRunner: true,
        lastAlive: runner.lastAlive,
        markedOfflineAt: runner.markedOfflineAt,
      },
      {
        now: at(minute),
        silentBefore: silentBeforeAt(minute),
        canMarkOffline: true,
      },
    );

  if (
    action === RunnerOfflineEpisodeAction.WentOffline ||
    action === RunnerOfflineEpisodeAction.StillOffline
  ) {
    runner.markedOfflineAt = at(minute).toISOString();
  }

  if (action === RunnerOfflineEpisodeAction.BackOnline) {
    runner.markedOfflineAt = null;
  }
};

// The Outage Notifications job at a minute, reading the row as it stands.
const lookAt: (minute: number) => Promise<void> = async (
  minute: number,
): Promise<void> => {
  readRunners.mockResolvedValue(heartbeats(minute) as never);
  await tellMasterAdmins({ now: at(minute), senders });
};

/*
 * From minute `from` to `to`: the Runner heartbeats each minute unless it
 * is stopped then, Runner:UpdateLiveStatus runs each minute, and the
 * Outage Notifications job every five.
 */
const run: (data: {
  from: number;
  to: number;
  isStoppedAt: (minute: number) => boolean;
  onMinute?: (minute: number) => void;
}) => Promise<void> = async (data: {
  from: number;
  to: number;
  isStoppedAt: (minute: number) => boolean;
  onMinute?: (minute: number) => void;
}): Promise<void> => {
  for (let minute: number = data.from; minute <= data.to; minute++) {
    if (!data.isStoppedAt(minute)) {
      runner.lastAlive = at(minute).toISOString();
    }

    updateLiveStatus(minute);

    if (minute % 5 === 0) {
      await lookAt(minute);
    }

    data.onMinute?.(minute);
  }
};

const healthFindings: (minute: number) => Array<InstallationHealthFinding> = (
  minute: number,
): Array<InstallationHealthFinding> => {
  return InstallationHealthUtil.globalRunnerFindings({
    globalRunners: heartbeats(minute),
  } as InstallationHealthFacts);
};

let isPostgresConnected: SpyInstance<typeof PostgresAppInstance.isConnected>;

beforeEach(() => {
  jest.clearAllMocks();
  sent = [];

  runner = {
    id: BUNDLED_GLOBAL_RUNNER_ID,
    name: "Global Runner",
    lastAlive: null,
    markedOfflineAt: null,
  };

  stored = {
    serverAlertPhoneNumber: new Phone("+15550100"),
    isServerAlertPushOn: undefined,
    adminNotificationEmail: new Email("ops@example.test"),
    serverAlertState: undefined,
  };

  (ServerSendingStatus.getAnswer as unknown as jest.Mock).mockResolvedValue(
    STANDING as never,
  );
  (GlobalProbesBehind.read as unknown as jest.Mock).mockResolvedValue(
    [] as never,
  );
  (
    ProbeSchedulingFleetMetrics.readWorkRefusals as unknown as jest.Mock
  ).mockResolvedValue(null as never);

  (GlobalConfigService.findOneById as unknown as jest.Mock).mockImplementation(
    async (): Promise<GlobalConfig> => {
      return { ...stored } as unknown as GlobalConfig;
    },
  );
  (
    GlobalConfigService.updateOneById as unknown as jest.Mock
  ).mockImplementation(async (data: unknown): Promise<void> => {
    stored.serverAlertState = (
      data as { data: { serverAlertState: JSONObject } }
    ).data.serverAlertState;
  });

  // PostgreSQL answers; the connections it counts are not read here.
  isPostgresConnected = jest
    .spyOn(PostgresAppInstance, "isConnected")
    .mockReturnValue(true);
  jest
    .spyOn(PostgresAppInstance, "getDataSource")
    .mockReturnValue(null as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the install's own global Runner stops for six minutes", () => {
  test("one Outage Notification says it is offline, and one that it is back, on the job's next look after it heartbeats again (#13065)", async () => {
    // It has run for an hour, and the job has seen it running.
    await run({
      from: -60,
      to: -1,
      isStoppedAt: () => {
        return false;
      },
    });
    expect(sent).toEqual([]);

    // Stopped at minute 0, started again at minute 6.
    const toldAt: Array<string> = [];
    await run({
      from: 0,
      to: 59,
      isStoppedAt: (minute: number): boolean => {
        return minute >= 0 && minute < 6;
      },
      onMinute: (minute: number): void => {
        while (toldAt.length < sent.length) {
          toldAt.push(`${minute} ${sent[toldAt.length]!.channel}`);
        }
      },
    });

    // Push, SMS and the Admin Notification Email: one notification each way.
    expect(
      sent.map((one: Sent): string => {
        return `${one.channel}: ${one.text}`;
      }),
    ).toEqual([
      "push: Global Runner of oneuptime.acme.io is offline: runbook steps that use global Runners wait and then fail. See OneUptime Health: http://oneuptime.acme.io/admin/health",
      "sms: Global Runner of oneuptime.acme.io is offline: runbook steps that use global Runners wait and then fail. See OneUptime Health: http://oneuptime.acme.io/admin/health",
      "email: Global Runner of oneuptime.acme.io is offline: runbook steps that use global Runners wait and then fail. See OneUptime Health: http://oneuptime.acme.io/admin/health",
      "push: Global Runners of oneuptime.acme.io heartbeat again: none is offline.",
      "sms: Global Runners of oneuptime.acme.io heartbeat again: none is offline.",
      "email: Global Runners of oneuptime.acme.io heartbeat again: none is offline.",
    ]);

    // Back since minute 6: said by the job's look at minute 10, not at minute 60.
    expect(toldAt.slice(3)).toEqual(["10 push", "10 sms", "10 email"]);

    // Running on: nothing more.
    sent = [];
    await run({
      from: 60,
      to: 60 + SERVER_ALERT_MIN_INTERVAL_MS / MINUTE,
      isStoppedAt: () => {
        return false;
      },
    });

    expect(sent).toEqual([]);
  });

  test("OneUptime Health names it while it is silent, and not once it heartbeats again", async () => {
    const silentAt: Array<number> = [];

    await run({
      from: -10,
      to: 12,
      isStoppedAt: (minute: number): boolean => {
        return minute >= 0 && minute < 6;
      },
      onMinute: (minute: number): void => {
        const findings: Array<InstallationHealthFinding> =
          healthFindings(minute);

        if (findings.length > 0) {
          silentAt.push(minute);
          expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
        }
      },
    });

    // From the alive window after its last heartbeat, at minute -1, to the next.
    expect(silentAt).toEqual([4, 5]);
  });

  test("a stop shorter than the alive window tells nobody", async () => {
    await run({
      from: -60,
      to: -1,
      isStoppedAt: () => {
        return false;
      },
    });

    await run({
      from: 0,
      to: 120,
      isStoppedAt: (minute: number): boolean => {
        return minute >= 1 && minute < 5;
      },
    });

    expect(sent).toEqual([]);
  });

  test("one that keeps stopping and starting is told of once", async () => {
    await run({
      from: -60,
      to: -1,
      isStoppedAt: () => {
        return false;
      },
    });

    // Down six minutes, up two, again and again, for half an hour.
    await run({
      from: 0,
      to: 30,
      isStoppedAt: (minute: number): boolean => {
        return minute % 8 < 6;
      },
    });

    expect(sent).toHaveLength(3);
  });
});

describe("what the job reads of the global Runners", () => {
  test("nothing while PostgreSQL cannot be read", async () => {
    isPostgresConnected.mockReturnValue(false);

    expect(await readGlobalRunnersOutage()).toBeNull();
    expect(readRunners).not.toHaveBeenCalled();
  });

  test("nothing, and no throw, when they cannot be read", async () => {
    readRunners.mockRejectedValue(
      new Error("relation does not exist") as never,
    );

    expect(await readGlobalRunnersOutage()).toBeNull();
  });

  test("the ones marked offline, from the marks", async () => {
    runner.lastAlive = at(-10).toISOString();
    runner.markedOfflineAt = at(-5).toISOString();
    readRunners.mockResolvedValue(heartbeats(0) as never);

    const outage: GlobalRunnersOutage | null = await readGlobalRunnersOutage();

    expect(outage?.isFailing).toBe(true);
    expect(outage?.offline).toEqual([runner]);
  });
});
