import { ProbeConnectionStatus } from "../../../../Models/DatabaseModels/Probe";
import Redis from "../../../../Server/Infrastructure/Redis";
import ProbeService, {
  ProbeDevicePollsBehind,
} from "../../../../Server/Services/ProbeService";
import logger from "../../../../Server/Utils/Logger";
import NetworkDeviceProbeBehindNotice, {
  PROBE_BEHIND_NOTICE_TTL_SECONDS,
} from "../../../../Server/Utils/Monitor/NetworkDeviceProbeBehindNotice";
import { StalePollProbe } from "../../../../Server/Utils/Monitor/NetworkDeviceStalePoll";
import ProbeDevicePollCapacityReader from "../../../../Server/Utils/Probe/ProbeDevicePollCapacityReader";
import ObjectID from "../../../../Types/ObjectID";
import {
  ProbeDevicePollCapacity,
  ProbeDevicePollCapacityVerdict,
  UNKNOWN_DEVICE_POLL_CAPACITY,
} from "../../../../Types/Probe/ProbeDevicePollCapacity";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * While a probe is behind on its network device polls, the devices waiting
 * in its queue keep their monitors' last status rather than being called
 * offline - so nobody is paged, and somebody must hear the probe is behind.
 * Its owners are told once a spell (a spell is named by when the probe fell
 * behind), however many runs of the stale check find its devices waiting,
 * and never without Redis to remember it. A fake Redis stands in for the
 * real one, and the owners' notification is spied.
 */

class FakeRedis {
  public values: Map<string, string> = new Map();
  public sets: Array<Array<unknown>> = [];
  public failWith: Error | null = null;

  public async set(
    key: string,
    value: string,
    ex: string,
    ttl: number,
    nx: string,
  ): Promise<string | null> {
    this.sets.push([key, value, ex, ttl, nx]);

    if (this.failWith) {
      throw this.failWith;
    }

    if (nx === "NX" && this.values.has(key)) {
      return null;
    }

    this.values.set(key, value);
    return "OK";
  }
}

const NOW: Date = new Date("2026-12-03T12:00:00.000Z");
const PROBE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const OTHER_PROBE_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);

function minutesAgo(minutes: number): Date {
  return new Date(NOW.getTime() - minutes * 60_000);
}

// A probe behind on its device polls since `lateSinceMinutesAgo`, by `behindByMinutes`.
function behindProbe(
  input: {
    lateSinceMinutesAgo?: number;
    behindByMinutes?: number | null;
  } = {},
): StalePollProbe {
  return {
    name: "DC-Core-Probe",
    connectionStatus: ProbeConnectionStatus.Connected,
    lastAlive: minutesAgo(1),
    devicePollsLateSince: minutesAgo(input.lateSinceMinutesAgo ?? 30),
    devicePollsLastLateAt: NOW,
    devicePollsLastLateDueAt:
      input.behindByMinutes === null
        ? undefined
        : minutesAgo(input.behindByMinutes ?? 20),
  };
}

type Told = {
  probeId: ObjectID;
  devicePollsBehind?: ProbeDevicePollsBehind | undefined;
};

let redis: FakeRedis;
let told: Array<Told>;
let notify: jest.SpyInstance;
let loggedErrors: jest.SpyInstance;
let readCapacity: jest.SpyInstance;

beforeEach(() => {
  redis = new FakeRedis();
  told = [];

  jest.spyOn(Redis, "getClient").mockReturnValue(redis as never);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);

  notify = jest
    .spyOn(ProbeService, "notifyOwnersOnStatusChange")
    .mockImplementation(async (data: Told): Promise<void> => {
      told.push(data);
    });

  loggedErrors = jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
  // What it needs to keep up: not known, unless a test says.
  readCapacity = jest
    .spyOn(ProbeDevicePollCapacityReader, "read")
    .mockResolvedValue(null);
  jest.spyOn(logger, "debug").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("telling a probe's owners its devices wait for it", () => {
  test("tells them once: the probe is behind, since when, by how far, and how many devices wait", async () => {
    const probe: StalePollProbe = behindProbe({
      lateSinceMinutesAgo: 30,
      behindByMinutes: 21,
    });

    expect(
      await NetworkDeviceProbeBehindNotice.tellOnce({
        probeId: PROBE_ID,
        probe: probe,
        waitingDeviceCount: 37,
      }),
    ).toBe(true);

    expect(told).toEqual([
      {
        probeId: PROBE_ID,
        devicePollsBehind: {
          behindSince: minutesAgo(30),
          behindBy: "21 minutes",
          waitingDeviceCount: 37,
        },
      },
    ]);

    // Taken before anyone is told, for the spell, with SET NX.
    expect(redis.sets).toEqual([
      [
        NetworkDeviceProbeBehindNotice.getKey(PROBE_ID, minutesAgo(30)),
        "1",
        "EX",
        PROBE_BEHIND_NOTICE_TTL_SECONDS,
        "NX",
      ],
    ]);
    expect(PROBE_BEHIND_NOTICE_TTL_SECONDS).toBe(30 * 24 * 60 * 60);
  });

  test("the same spell is told once, however many runs find its devices waiting", async () => {
    for (let run: number = 0; run < 5; run++) {
      await NetworkDeviceProbeBehindNotice.tellOnce({
        probeId: PROBE_ID,
        probe: behindProbe(),
        waitingDeviceCount: 10 + run,
      });
    }

    expect(notify).toHaveBeenCalledTimes(1);
    expect(told[0]!.devicePollsBehind?.waitingDeviceCount).toBe(10);
  });

  test("a probe that catches up and falls behind again is a new spell, told of in turn", async () => {
    expect(
      await NetworkDeviceProbeBehindNotice.tellOnce({
        probeId: PROBE_ID,
        probe: behindProbe({ lateSinceMinutesAgo: 90 }),
        waitingDeviceCount: 3,
      }),
    ).toBe(true);

    expect(
      await NetworkDeviceProbeBehindNotice.tellOnce({
        probeId: PROBE_ID,
        probe: behindProbe({ lateSinceMinutesAgo: 30 }),
        waitingDeviceCount: 3,
      }),
    ).toBe(true);

    expect(
      told.map((notice: Told): Date | undefined => {
        return notice.devicePollsBehind?.behindSince;
      }),
    ).toEqual([minutesAgo(90), minutesAgo(30)]);
  });

  test("each probe's owners are told of their own probe", async () => {
    for (const probeId of [PROBE_ID, OTHER_PROBE_ID]) {
      expect(
        await NetworkDeviceProbeBehindNotice.tellOnce({
          probeId: probeId,
          probe: behindProbe(),
          waitingDeviceCount: 1,
        }),
      ).toBe(true);
    }

    expect(
      told.map((notice: Told): string => {
        return notice.probeId.toString();
      }),
    ).toEqual([PROBE_ID.toString(), OTHER_PROBE_ID.toString()]);
  });

  test("how far behind is left out while no due time is kept", async () => {
    await NetworkDeviceProbeBehindNotice.tellOnce({
      probeId: PROBE_ID,
      probe: behindProbe({ behindByMinutes: null }),
      waitingDeviceCount: 2,
    });

    expect(told[0]!.devicePollsBehind).toEqual({
      behindSince: minutesAgo(30),
      behindBy: undefined,
      waitingDeviceCount: 2,
    });
  });

  test("a probe that is not behind, or with no device waiting, tells nobody and takes nothing", async () => {
    const notBehind: Array<StalePollProbe> = [
      {
        name: "DC-Core-Probe",
        connectionStatus: ProbeConnectionStatus.Connected,
      },
      // One late reading is not behind yet.
      {
        ...behindProbe(),
        devicePollsLateSince: NOW,
        devicePollsLastLateAt: NOW,
      },
    ];

    for (const probe of notBehind) {
      expect(
        await NetworkDeviceProbeBehindNotice.tellOnce({
          probeId: PROBE_ID,
          probe: probe,
          waitingDeviceCount: 4,
        }),
      ).toBe(false);
    }

    expect(
      await NetworkDeviceProbeBehindNotice.tellOnce({
        probeId: PROBE_ID,
        probe: behindProbe(),
        waitingDeviceCount: 0,
      }),
    ).toBe(false);

    expect(redis.sets).toEqual([]);
    expect(notify).not.toHaveBeenCalled();
  });

  test("without Redis nobody is told: a run that cannot remember telling would tell every five minutes", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    expect(
      await NetworkDeviceProbeBehindNotice.tellOnce({
        probeId: PROBE_ID,
        probe: behindProbe(),
        waitingDeviceCount: 4,
      }),
    ).toBe(false);

    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(Redis, "getClient").mockReturnValue(null);

    expect(
      await NetworkDeviceProbeBehindNotice.tellOnce({
        probeId: PROBE_ID,
        probe: behindProbe(),
        waitingDeviceCount: 4,
      }),
    ).toBe(false);

    expect(notify).not.toHaveBeenCalled();
  });

  test("a spell that cannot be taken tells nobody, and is logged; a later run tells them", async () => {
    redis.failWith = new Error("READONLY You can't write against a replica");

    expect(
      await NetworkDeviceProbeBehindNotice.tellOnce({
        probeId: PROBE_ID,
        probe: behindProbe(),
        waitingDeviceCount: 4,
      }),
    ).toBe(false);
    expect(notify).not.toHaveBeenCalled();
    expect(loggedErrors).toHaveBeenCalled();

    redis.failWith = null;

    expect(
      await NetworkDeviceProbeBehindNotice.tellOnce({
        probeId: PROBE_ID,
        probe: behindProbe(),
        waitingDeviceCount: 4,
      }),
    ).toBe(true);
    expect(notify).toHaveBeenCalledTimes(1);
  });

  test("a notification that fails is logged and never thrown, and the spell stays taken: nobody is told twice", async () => {
    notify.mockRejectedValueOnce(new Error("mail queue unavailable"));

    expect(
      await NetworkDeviceProbeBehindNotice.tellOnce({
        probeId: PROBE_ID,
        probe: behindProbe(),
        waitingDeviceCount: 4,
      }),
    ).toBe(true);
    expect(loggedErrors).toHaveBeenCalled();

    expect(
      await NetworkDeviceProbeBehindNotice.tellOnce({
        probeId: PROBE_ID,
        probe: behindProbe(),
        waitingDeviceCount: 4,
      }),
    ).toBe(false);
    expect(notify).toHaveBeenCalledTimes(1);
  });

  test("a spell's key names the probe and when it fell behind", () => {
    expect(
      NetworkDeviceProbeBehindNotice.getKey(PROBE_ID, minutesAgo(30)),
    ).toBe(
      `network-device-probe-behind-told:${PROBE_ID.toString()}:${minutesAgo(30).toISOString()}`,
    );
  });
});

/*
 * #11880: the notice says what the probe needs to keep up when OneUptime
 * can tell - how many devices it polls a minute, how many it needs to, and
 * what to set on how many copies (ProbeDevicePollCapacityReader) - read
 * only for a spell it tells of.
 */
describe("what the probe needs to keep up", () => {
  const needsMore: ProbeDevicePollCapacity = {
    verdict: ProbeDevicePollCapacityVerdict.NeedsMore,
    deviceCount: 6000,
    pollsDuePerMinute: 1200,
    pollsPerMinute: 6000 / 31,
    suggestedCopies: 5,
    suggestedPollsAtOnceEach: 195,
  };

  test("is told with the spell, read for its probe", async () => {
    readCapacity.mockResolvedValue(needsMore);
    const probe: StalePollProbe = behindProbe();

    await NetworkDeviceProbeBehindNotice.tellOnce({
      probeId: PROBE_ID,
      probe: probe,
      waitingDeviceCount: 37,
    });

    expect(told[0]!.devicePollsBehind?.capacity).toEqual(needsMore);
    expect(readCapacity).toHaveBeenCalledTimes(1);
    expect(readCapacity.mock.calls[0]![0]).toEqual({
      probeId: PROBE_ID,
      probe: probe,
      now: expect.any(Date),
    });
  });

  test("a probe catching up is told so", async () => {
    const catchingUp: ProbeDevicePollCapacity = {
      ...needsMore,
      verdict: ProbeDevicePollCapacityVerdict.CatchingUp,
      pollsPerMinute: 1500,
      suggestedCopies: null,
      suggestedPollsAtOnceEach: null,
    };
    readCapacity.mockResolvedValue(catchingUp);

    await NetworkDeviceProbeBehindNotice.tellOnce({
      probeId: PROBE_ID,
      probe: behindProbe(),
      waitingDeviceCount: 3,
    });

    expect(told[0]!.devicePollsBehind?.capacity).toEqual(catchingUp);
  });

  test("nothing of it when OneUptime cannot tell", async () => {
    readCapacity.mockResolvedValue({ ...UNKNOWN_DEVICE_POLL_CAPACITY });

    await NetworkDeviceProbeBehindNotice.tellOnce({
      probeId: PROBE_ID,
      probe: behindProbe(),
      waitingDeviceCount: 3,
    });

    expect(told[0]!.devicePollsBehind?.capacity).toBeUndefined();
  });

  test("read only for a spell it tells of: a run that tells nobody reads nothing", async () => {
    readCapacity.mockResolvedValue(needsMore);

    for (let run: number = 0; run < 4; run++) {
      await NetworkDeviceProbeBehindNotice.tellOnce({
        probeId: PROBE_ID,
        probe: behindProbe(),
        waitingDeviceCount: 3,
      });
    }

    expect(notify).toHaveBeenCalledTimes(1);
    expect(readCapacity).toHaveBeenCalledTimes(1);
  });
});
