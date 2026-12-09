import {
  ServerAlertSenders,
  tellMasterAdmins,
} from "../../FeatureSet/Workers/Jobs/ServerAlerts/TellMasterAdmins";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import ServerSendingStatus from "Common/Server/Utils/ServerSending/ServerSendingStatus";
import GlobalProbesBehind from "Common/Server/Utils/Probe/GlobalProbesBehind";
import ProbeSchedulingFleetMetrics from "Common/Server/Utils/Probe/ProbeSchedulingFleetMetrics";
import Email from "Common/Types/Email";
import { JSONObject } from "Common/Types/JSON";
import Phone from "Common/Types/Phone";
import { ProbeWorkRefusals } from "Common/Types/Probe/ProbeWorkRefusals";
import {
  ServerChannelStatus,
  ServerSendingChannel,
  ServerSendingState,
  ServerSendingStatusAnswer,
} from "Common/Types/ServerSending/ServerSendingStatus";
import {
  MINUTE_MS,
  SimulatedAppReplica,
  SimulatedOutage,
} from "Common/Tests/Helpers/ProbeWorkRefusedOutage";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * THE MASTER ADMINS' JOB, THROUGH THE 27 NOVEMBER 2026 OUTAGE (OneUptime
 * issue #11323).
 *
 * The real job (TellMasterAdmins), every five minutes, against App replicas
 * whose probe scheduling limits lose their slots and answer every probe with
 * the empty list, their views in (an in-memory) Valkey
 * (Common/Tests/Helpers/ProbeWorkRefusedOutage). The server here runs only
 * custom probes: before, it heard of nothing at all, since every other
 * subject is about email or global probes.
 *
 *   - Twelve hours of both replicas refusing are told once, by push, SMS
 *     and the Admin Notification Email, naming both replicas; and once more
 *     once they are restarted.
 *   - A replica that flaps for three hours is told of once, and once more
 *     half an hour after it settles.
 *   - With the replicas' views unreadable, nothing is said of them.
 *
 * The database, where the server stands and the senders are stood in for.
 */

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
      runWithInstanceHealthLease: jest.fn(
        async (data: { run: () => Promise<void> }): Promise<void> => {
          await data.run();
        },
      ),
    };
  },
);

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

jest.mock("Common/Server/Services/GlobalConfigService", () => {
  return {
    __esModule: true,
    default: { findOneById: jest.fn(), updateOneById: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/ServerSending/ServerSendingStatus", () => {
  return { __esModule: true, default: { getAnswer: jest.fn() } };
});

jest.mock("Common/Server/Utils/Probe/GlobalProbesBehind", () => {
  return {
    __esModule: true,
    default: {
      read: jest.fn(),
      getAlarmEntries: jest.fn(() => {
        return [];
      }),
      getAlarmText: jest.fn(() => {
        return null;
      }),
    },
  };
});

jest.mock("Common/Server/Utils/Logger");

const REPLICAS: Array<string> = [
  "oneuptime-app-7f9c5d8b4-x2kqp:1",
  "oneuptime-app-7f9c5d8b4-hm2zs:1",
];

interface Sent {
  at: number;
  channel: "push" | "sms" | "email";
  text: string;
}

let sent: Array<Sent> = [];

const senders: ServerAlertSenders = {
  push: async (data: { title: string; body: string }): Promise<boolean> => {
    sent.push({ at: Date.now(), channel: "push", text: data.body });
    return true;
  },
  sms: async (data: { to: Phone; text: string }): Promise<boolean> => {
    sent.push({ at: Date.now(), channel: "sms", text: data.text });
    return true;
  },
  email: async (data: { to: Email; body: string }): Promise<boolean> => {
    sent.push({ at: Date.now(), channel: "email", text: data.body });
    return true;
  },
};

// The one settings row, as the job reads and writes it.
let stored: { serverAlertState: JSONObject | undefined } = {
  serverAlertState: undefined,
};

// A server whose probes are all custom ones: no global probe at all.
function standing(): ServerSendingStatusAnswer {
  return {
    channels: [
      ServerSendingChannel.Email,
      ServerSendingChannel.SMS,
      ServerSendingChannel.Call,
      ServerSendingChannel.Push,
    ].map((channel: ServerSendingChannel): ServerChannelStatus => {
      return {
        channel,
        state: ServerSendingState.Working,
      } as ServerChannelStatus;
    }),
    globalProbes: null,
  };
}

type ReadWorkRefusals = () => Promise<ProbeWorkRefusals | null>;

const readWorkRefusals: Mock<ReadWorkRefusals> = jest.fn<ReadWorkRefusals>();

beforeEach(() => {
  jest.useFakeTimers({
    doNotFake: ["nextTick", "setImmediate", "queueMicrotask", "performance"],
  });
  jest.setSystemTime(Date.parse("2026-11-27T04:00:00.000Z"));

  sent = [];
  stored = { serverAlertState: undefined };

  (GlobalConfigService.findOneById as unknown as jest.Mock).mockImplementation(
    async () => {
      return {
        serverAlertPhoneNumber: new Phone("+15550100"),
        isServerAlertPushOn: true,
        adminNotificationEmail: new Email("ops@acme.io"),
        serverAlertState: stored.serverAlertState,
      };
    },
  );
  (
    GlobalConfigService.updateOneById as unknown as jest.Mock
  ).mockImplementation(async (...args: Array<unknown>) => {
    const data: JSONObject = (args[0] as { data: JSONObject }).data;
    stored.serverAlertState = data["serverAlertState"] as JSONObject;
  });
  (ServerSendingStatus.getAnswer as unknown as jest.Mock).mockImplementation(
    async () => {
      return standing();
    },
  );
  (GlobalProbesBehind.read as unknown as jest.Mock).mockImplementation(
    async () => {
      return [];
    },
  );

  jest
    .spyOn(ProbeSchedulingFleetMetrics, "readWorkRefusals")
    .mockImplementation(readWorkRefusals as never);
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

/*
 * Minutes of the outage until `until`, the job running every five, as its
 * cron does. `before` comes before each minute: what changes on a replica.
 */
async function runWithTheJob(
  outage: SimulatedOutage,
  until: number,
  before: (minuteStart: number) => Promise<void> | void = (): void => {},
): Promise<void> {
  readWorkRefusals.mockImplementation(
    async (): Promise<ProbeWorkRefusals | null> => {
      return await outage.readWorkRefusals();
    },
  );

  while (Date.now() < until) {
    await before(Date.now());
    await outage.runMinute();

    if (Math.floor(Date.now() / MINUTE_MS) % 5 === 0) {
      await tellMasterAdmins({ now: new Date(Date.now()), senders: senders });
    }
  }
}

describe("the master admins' job through the outage", () => {
  test("twelve hours of both replicas refusing every probe are told once, by every channel, naming both - and once more after the restart", async () => {
    const outage: SimulatedOutage = new SimulatedOutage({
      replicas: REPLICAS,
      probes: 5,
    });
    const lostAt: number = Date.parse("2026-11-27T04:10:00.000Z");
    const restartedAt: number = Date.parse("2026-11-27T16:24:00.000Z");

    await runWithTheJob(
      outage,
      Date.parse("2026-11-27T16:40:00.000Z"),
      async (minuteStart: number): Promise<void> => {
        if (minuteStart === lostAt) {
          for (const replica of outage.replicas) {
            await replica.loseItsSlots();
          }
        }

        if (minuteStart === restartedAt) {
          outage.restart(0, "oneuptime-app-6c2d1a9f7-pq4vb:1");
          outage.restart(1, "oneuptime-app-6c2d1a9f7-wz8lm:1");
        }
      },
    );

    expect(
      sent.map((message: Sent): string => {
        return `${new Date(message.at).toISOString()} ${message.channel}`;
      }),
    ).toEqual([
      "2026-11-27T04:15:00.000Z push",
      "2026-11-27T04:15:00.000Z sms",
      "2026-11-27T04:15:00.000Z email",
      "2026-11-27T16:25:00.000Z push",
      "2026-11-27T16:25:00.000Z sms",
      "2026-11-27T16:25:00.000Z email",
    ]);
    expect(sent[0]!.text).toBe(
      "2 App replicas of oneuptime.acme.io have answered most probe requests for work busy for 4 minutes: oneuptime-app-7f9c5d8b4-x2kqp:1 and oneuptime-app-7f9c5d8b4-hm2zs:1. They refused at least 5 probes their work: their monitors are checked late, or not at all. See OneUptime Health: http://oneuptime.acme.io/admin/health",
    );
    expect(sent[3]!.text).toBe(
      "App replicas of oneuptime.acme.io hand probes their work again: none answers most probe requests busy.",
    );
  }, 600000);

  test("a replica that flaps for three hours is told of once, and once more half an hour after it settles", async () => {
    const outage: SimulatedOutage = new SimulatedOutage({
      replicas: REPLICAS,
      probes: 5,
    });
    const flapping: SimulatedAppReplica = outage.replicas[0]!;
    // After the job's first look, which only notes where things stand.
    const flapsFrom: number = Date.parse("2026-11-27T04:10:00.000Z");
    const settlesAt: number = Date.parse("2026-11-27T07:00:00.000Z");

    await runWithTheJob(
      outage,
      Date.parse("2026-11-27T08:30:00.000Z"),
      async (minuteStart: number): Promise<void> => {
        // Four minutes in six without its slots, until it settles.
        const minuteOfCycle: number = Math.floor(minuteStart / MINUTE_MS) % 6;

        if (
          minuteStart >= flapsFrom &&
          minuteStart < settlesAt &&
          minuteOfCycle === 0
        ) {
          await flapping.loseItsSlots();
        } else if (minuteOfCycle === 4) {
          flapping.getsItsSlotsBack();
        }
      },
    );

    const told: Array<Sent> = sent.filter((message: Sent): boolean => {
      return message.channel === "push";
    });

    expect(told).toHaveLength(2);
    expect(told[0]!.text).toMatch(
      /^App replica oneuptime-app-7f9c5d8b4-x2kqp:1 of oneuptime\.acme\.io has answered most probe requests for work busy/,
    );
    expect(told[1]!.text).toMatch(/hand probes their work again/);
    expect(told[1]!.at - settlesAt).toBeGreaterThanOrEqual(30 * MINUTE_MS);
  }, 600000);

  test("with the replicas' views unreadable, nothing is said of them, and what was told stands", async () => {
    const outage: SimulatedOutage = new SimulatedOutage({
      replicas: REPLICAS,
      probes: 5,
    });

    // The first look notes that the replicas hand out the work.
    await runWithTheJob(outage, Date.parse("2026-11-27T04:05:00.000Z"));

    for (const replica of outage.replicas) {
      await replica.loseItsSlots();
    }

    readWorkRefusals.mockImplementation(async () => {
      return null;
    });

    for (let minute: number = 0; minute < 60; minute++) {
      await outage.runMinute();

      if (Math.floor(Date.now() / MINUTE_MS) % 5 === 0) {
        await tellMasterAdmins({ now: new Date(Date.now()), senders: senders });
      }
    }

    expect(sent).toEqual([]);
    expect(
      (stored.serverAlertState as JSONObject)["probeWorkRefused"],
    ).toMatchObject({ told: "working" });
  }, 600000);
});
