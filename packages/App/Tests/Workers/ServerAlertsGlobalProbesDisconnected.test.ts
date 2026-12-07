import {
  readGlobalProbesDisconnected,
  ServerAlertSenders,
  tellMasterAdmins,
} from "../../FeatureSet/Workers/Jobs/ServerAlerts/TellMasterAdmins";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import GlobalProbesBehind from "Common/Server/Utils/Probe/GlobalProbesBehind";
import GlobalProbesDisconnectedReader from "Common/Server/Utils/Probe/GlobalProbesDisconnectedReader";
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
import {
  DisconnectedGlobalProbe,
  GlobalProbesDisconnected,
  ReportingGlobalProbe,
} from "Common/Types/Probe/GlobalProbesDisconnected";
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
 * A GLOBAL PROBE THAT STOPS WHILE ANOTHER STILL REPORTS, AS THE MASTER
 * ADMINS HEAR OF IT (#12953).
 *
 * Probe-1 reports throughout; Probe-2 stops. Minute by minute, Workers
 * Probe:UpdateConnectionStatus marks a probe Disconnected once it has not
 * reported for three minutes, and every five minutes the Outage
 * Notifications job reads the global probes as OneUptime Health reads them:
 * one notification naming Probe-2, none while it stays stopped, and one
 * when it reports again. OneUptime Health names it, when it last reported
 * and how many monitors only it checks. With every global probe stopped,
 * only the notification there always was is sent.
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

jest.mock("Common/Server/Utils/Probe/GlobalProbesDisconnectedReader", () => {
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

// Probe:UpdateConnectionStatus marks a probe silent this long Disconnected.
const DISCONNECTED_AFTER_MINUTES: number = 3;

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

interface GlobalProbeRow {
  id: string;
  name: string;
  lastAliveMinute: number;
  isConnected: boolean;
  // The monitors it is enabled on, and those only it checks.
  monitors: number;
  unchecked: number;
}

let rows: Array<GlobalProbeRow> = [];

// Probe:UpdateConnectionStatus at a minute.
const updateConnectionStatus: (minute: number) => void = (
  minute: number,
): void => {
  for (const row of rows) {
    row.isConnected = minute - row.lastAliveMinute < DISCONNECTED_AFTER_MINUTES;
  }
};

// The global probes, as GlobalProbesDisconnectedReader reads them.
const read: () => GlobalProbesDisconnected = (): GlobalProbesDisconnected => {
  return {
    disconnected: rows
      .filter((row: GlobalProbeRow): boolean => {
        return !row.isConnected;
      })
      .map((row: GlobalProbeRow): DisconnectedGlobalProbe => {
        return {
          id: row.id,
          name: row.name,
          lastAlive: at(row.lastAliveMinute).toISOString(),
          monitors: row.monitors,
          unchecked: row.unchecked,
        };
      }),
    reporting: rows
      .filter((row: GlobalProbeRow): boolean => {
        return row.isConnected;
      })
      .map((row: GlobalProbeRow): ReportingGlobalProbe => {
        return { id: row.id, name: row.name };
      }),
  };
};

// Where the server stands: its channels work, and the global probes report.
const standing: () => ServerSendingStatusAnswer =
  (): ServerSendingStatusAnswer => {
    return {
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
      globalProbes: {
        total: rows.length,
        reporting: rows.filter((row: GlobalProbeRow): boolean => {
          return row.isConnected;
        }).length,
      },
    };
  };

const readDisconnected: jest.Mock =
  GlobalProbesDisconnectedReader.read as unknown as jest.Mock;

/*
 * From minute `from` to `to`: each probe reports each minute unless it is
 * stopped then, Probe:UpdateConnectionStatus runs each minute, and the
 * Outage Notifications job every five.
 */
const run: (data: {
  from: number;
  to: number;
  isStoppedAt: (probe: GlobalProbeRow, minute: number) => boolean;
  onMinute?: (minute: number) => void;
}) => Promise<void> = async (data: {
  from: number;
  to: number;
  isStoppedAt: (probe: GlobalProbeRow, minute: number) => boolean;
  onMinute?: (minute: number) => void;
}): Promise<void> => {
  for (let minute: number = data.from; minute <= data.to; minute++) {
    for (const row of rows) {
      if (!data.isStoppedAt(row, minute)) {
        row.lastAliveMinute = minute;
      }
    }

    updateConnectionStatus(minute);

    if (minute % 5 === 0) {
      (ServerSendingStatus.getAnswer as unknown as jest.Mock).mockResolvedValue(
        standing() as never,
      );
      readDisconnected.mockResolvedValue(read() as never);
      await tellMasterAdmins({ now: at(minute), senders });
    }

    data.onMinute?.(minute);
  }
};

const isProbe2: (probe: GlobalProbeRow) => boolean = (
  probe: GlobalProbeRow,
): boolean => {
  return probe.name === "Probe-2";
};

const neverStopped: () => boolean = (): boolean => {
  return false;
};

let isPostgresConnected: SpyInstance<typeof PostgresAppInstance.isConnected>;

beforeEach(() => {
  jest.clearAllMocks();
  sent = [];

  rows = [
    {
      id: "11111111-1111-4111-8111-111111111111",
      name: "Probe-1",
      lastAliveMinute: -100,
      isConnected: true,
      monitors: 20,
      unchecked: 5,
    },
    {
      id: "22222222-2222-4222-8222-222222222222",
      name: "Probe-2",
      lastAliveMinute: -100,
      isConnected: true,
      monitors: 15,
      unchecked: 12,
    },
  ];

  stored = {
    serverAlertPhoneNumber: new Phone("+15550100"),
    isServerAlertPushOn: undefined,
    adminNotificationEmail: new Email("ops@example.test"),
    serverAlertState: undefined,
  };

  (GlobalProbesBehind.read as unknown as jest.Mock).mockResolvedValue(
    [] as never,
  );
  (
    ProbeSchedulingFleetMetrics.readWorkRefusals as unknown as jest.Mock
  ).mockResolvedValue(null as never);
  (GlobalRunnerHeartbeatsReader.read as unknown as jest.Mock).mockResolvedValue(
    { runners: [], silentBefore: START.toISOString() } as never,
  );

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

describe("Probe-2 stops while Probe-1 reports", () => {
  test("one Outage Notification names it, none follows while it stays stopped, and one says it reports again", async () => {
    // Both have run for an hour, and the job has seen them run.
    await run({ from: -60, to: -1, isStoppedAt: neverStopped });
    expect(sent).toEqual([]);

    // Probe-2 stops at minute 0, for two hours.
    await run({
      from: 0,
      to: 120,
      isStoppedAt: (probe: GlobalProbeRow, minute: number): boolean => {
        return isProbe2(probe) && minute >= 0;
      },
    });

    // Push, SMS and the Admin Notification Email: one notification.
    expect(
      sent.map((one: Sent): string => {
        return one.channel;
      }),
    ).toEqual(["push", "sms", "email"]);

    /*
     * Its last sentence carries OneUptime Health's address, as every outage
     * notification's does (#12790).
     */
    for (const one of sent) {
      expect(one.text).toBe(
        "Global probe Probe-2 of oneuptime.acme.io has not reported for 6 minutes. 12 monitors are checked by no other probe, and 3 are checked from fewer probes than set. See OneUptime Health: http://oneuptime.acme.io/admin/health",
      );
    }

    expect(sent[0]!.title).toBe(
      "Global probe Probe-2 of oneuptime.acme.io stopped reporting",
    );

    // It reports again.
    sent = [];
    await run({ from: 121, to: 130, isStoppedAt: neverStopped });

    expect(
      sent.map((one: Sent): string => {
        return `${one.channel}: ${one.text}`;
      }),
    ).toEqual([
      "push: Global probe Probe-2 of oneuptime.acme.io reports again.",
      "sms: Global probe Probe-2 of oneuptime.acme.io reports again.",
      "email: Global probe Probe-2 of oneuptime.acme.io reports again.",
    ]);

    // And nothing more.
    sent = [];
    await run({
      from: 131,
      to: 131 + SERVER_ALERT_MIN_INTERVAL_MS / MINUTE,
      isStoppedAt: neverStopped,
    });
    expect(sent).toEqual([]);
  });

  test("OneUptime Health names it, when it last reported and how many monitors only it checks, while it is stopped", async () => {
    const namedAt: Array<number> = [];

    await run({
      from: -10,
      to: 12,
      isStoppedAt: (probe: GlobalProbeRow, minute: number): boolean => {
        return isProbe2(probe) && minute >= 0 && minute < 8;
      },
      onMinute: (minute: number): void => {
        const findings: Array<InstallationHealthFinding> =
          InstallationHealthUtil.globalProbeDisconnectedFindings({
            globalProbesDisconnected: read(),
          } as InstallationHealthFacts);

        if (findings.length > 0) {
          namedAt.push(minute);
          expect(findings[0]!.level).toBe(InstallationHealthLevel.Fix);
          expect(findings[0]!.sentence).toBe(
            "Global probe Probe-2 has not reported since 2026-12-04 08:59 UTC. 12 monitors are checked by no other probe, and 3 monitors are checked from fewer probes than set.",
          );
        }
      },
    });

    // Disconnected three minutes after its last report, at minute -1, until it reports again.
    expect(namedAt).toEqual([2, 3, 4, 5, 6, 7]);
  });

  test("with every global probe stopped, only the notification there always was is sent", async () => {
    await run({ from: -60, to: -1, isStoppedAt: neverStopped });

    await run({
      from: 0,
      to: 59,
      isStoppedAt: () => {
        return true;
      },
    });

    expect(
      sent.map((one: Sent): string => {
        return `${one.channel}: ${one.title || ""}${one.title ? " - " : ""}${one.text}`;
      }),
    ).toEqual([
      "push: No global probe of oneuptime.acme.io is reporting - No global probe of oneuptime.acme.io is reporting, so the monitors they check are not checked. See them in the Admin Dashboard, under Settings > Global Probes.",
      "sms: No global probe of oneuptime.acme.io is reporting, so the monitors they check are not checked. See them in the Admin Dashboard, under Settings > Global Probes.",
      "email: No global probe of oneuptime.acme.io is reporting - No global probe of oneuptime.acme.io is reporting, so the monitors they check are not checked. See them in the Admin Dashboard, under Settings > Global Probes.",
    ]);
  });
});

describe("what the job reads of the global probes", () => {
  test("nothing while PostgreSQL cannot be read", async () => {
    isPostgresConnected.mockReturnValue(false);

    expect(await readGlobalProbesDisconnected()).toBeNull();
    expect(readDisconnected).not.toHaveBeenCalled();
  });

  test("nothing, and no throw, when they cannot be read", async () => {
    readDisconnected.mockRejectedValue(
      new Error("relation does not exist") as never,
    );

    expect(await readGlobalProbesDisconnected()).toBeNull();
  });

  test("as OneUptime Health reads them", async () => {
    readDisconnected.mockResolvedValue(read() as never);

    expect(await readGlobalProbesDisconnected()).toEqual(read());
  });
});
