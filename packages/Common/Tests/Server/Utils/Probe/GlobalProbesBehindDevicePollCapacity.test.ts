import GlobalProbesBehind from "../../../../Server/Utils/Probe/GlobalProbesBehind";
import ProbeDevicePollCapacityReader from "../../../../Server/Utils/Probe/ProbeDevicePollCapacityReader";
import ProbeService from "../../../../Server/Services/ProbeService";
import Probe, {
  ProbeConnectionStatus,
} from "../../../../Models/DatabaseModels/Probe";
import { InstallationHealthProbeBehind } from "../../../../Types/InstallationHealth/InstallationHealth";
import ObjectID from "../../../../Types/ObjectID";
import { ProbeBehindWork } from "../../../../Types/Probe/ProbeBehind";
import {
  ProbeDevicePollCapacity,
  ProbeDevicePollCapacityVerdict,
  UNKNOWN_DEVICE_POLL_CAPACITY,
} from "../../../../Types/Probe/ProbeDevicePollCapacity";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

/*
 * WHAT A GLOBAL PROBE BEHIND ON ITS NETWORK DEVICES NEEDS TO KEEP UP, FOR
 * ONEUPTIME HEALTH (OneUptime issue #11880).
 *
 * A self-hosted server's own probes are global, so OneUptime Health is
 * where their master admins read that one is behind - and, now, what to
 * set. GlobalProbesBehind reads it for each global probe behind on its
 * devices when asked (OneUptime Health asks), through the reader a
 * project's probe page reads it with. The master admins' notifications
 * read the probes behind each time ServerAlerts looks, without it.
 */

// GlobalProbesBehind reads the probes through it; these tests never do.
jest.mock("../../../../Server/Services/ProbeService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

const NEEDS_MORE: ProbeDevicePollCapacity = {
  verdict: ProbeDevicePollCapacityVerdict.NeedsMore,
  deviceCount: 6000,
  pollsDuePerMinute: 1200,
  pollsPerMinute: 6000 / 31,
  suggestedCopies: 5,
  suggestedPollsAtOnceEach: 195,
};

// Behind on its network devices since 11:20, and on its monitor checks since 11:40.
function behindProbe(id: string): Probe {
  const probe: Probe = new Probe();
  probe.id = new ObjectID(id);
  probe.name = `Probe ${id.slice(0, 4)}`;
  probe.connectionStatus = ProbeConnectionStatus.Connected;
  probe.devicePollsLateSince = new Date("2026-12-03T11:20:00.000Z");
  probe.devicePollsLastLateAt = new Date("2026-12-03T11:59:00.000Z");
  probe.devicePollsLastLateDueAt = new Date("2026-12-03T11:33:00.000Z");
  probe.checksLateSince = new Date("2026-12-03T11:40:00.000Z");
  probe.checksLastLateAt = new Date("2026-12-03T11:59:00.000Z");
  return probe;
}

const FIRST: string = "11111111-1111-4111-8111-111111111111";
const SECOND: string = "22222222-2222-4222-8222-222222222222";

let readCapacity: SpyInstance<typeof ProbeDevicePollCapacityReader.read>;

beforeEach(() => {
  readCapacity = jest
    .spyOn(ProbeDevicePollCapacityReader, "read")
    .mockResolvedValue(NEEDS_MORE);
});

afterEach(() => {
  jest.restoreAllMocks();
  (ProbeService.findBy as unknown as Mock).mockReset();
});

function entryFor(
  entries: Array<InstallationHealthProbeBehind>,
  id: string,
  work: ProbeBehindWork,
): InstallationHealthProbeBehind | undefined {
  return entries.find((entry: InstallationHealthProbeBehind): boolean => {
    return entry.id === id && entry.work === work;
  });
}

describe("the global probes behind, for OneUptime Health", () => {
  test("one behind on its network devices carries what it needs to keep up, read with the probe as read", async () => {
    const probe: Probe = behindProbe(FIRST);
    (ProbeService.findBy as unknown as Mock).mockResolvedValueOnce([
      probe,
    ] as never);

    const entries: Array<InstallationHealthProbeBehind> =
      await GlobalProbesBehind.read({ withDevicePollCapacity: true });

    expect(
      entryFor(entries, FIRST, ProbeBehindWork.DevicePolls)?.capacity,
    ).toEqual(NEEDS_MORE);
    // Its monitor checks are not its devices.
    expect(
      entryFor(entries, FIRST, ProbeBehindWork.MonitorChecks)?.capacity,
    ).toBeUndefined();

    expect(readCapacity).toHaveBeenCalledTimes(1);
    const asked: Parameters<typeof ProbeDevicePollCapacityReader.read>[0] =
      readCapacity.mock.calls[0]![0];
    expect(asked.probeId.toString()).toBe(FIRST);
    expect(asked.probe).toBe(probe);

    // The reader needs to know the probe is connected.
    expect(
      (
        (ProbeService.findBy as unknown as Mock).mock.calls[0]![0] as {
          select: Record<string, unknown>;
        }
      ).select["connectionStatus"],
    ).toBe(true);
  });

  test("each global probe behind on its devices is read for itself", async () => {
    (ProbeService.findBy as unknown as Mock).mockResolvedValueOnce([
      behindProbe(FIRST),
      behindProbe(SECOND),
    ] as never);
    readCapacity.mockImplementation(
      async (data: {
        probeId: ObjectID;
      }): Promise<ProbeDevicePollCapacity | null> => {
        return data.probeId.toString() === FIRST
          ? NEEDS_MORE
          : { ...NEEDS_MORE, suggestedCopies: 2, suggestedPollsAtOnceEach: 60 };
      },
    );

    const entries: Array<InstallationHealthProbeBehind> =
      await GlobalProbesBehind.read({ withDevicePollCapacity: true });

    expect(
      entryFor(entries, FIRST, ProbeBehindWork.DevicePolls)?.capacity
        ?.suggestedPollsAtOnceEach,
    ).toBe(195);
    expect(
      entryFor(entries, SECOND, ProbeBehindWork.DevicePolls)?.capacity
        ?.suggestedPollsAtOnceEach,
    ).toBe(60);
  });

  test.each([
    ["the probe is not behind enough to size, or not connected", null],
    ["it is not known", { ...UNKNOWN_DEVICE_POLL_CAPACITY }],
  ])(
    "nothing is carried when %s",
    async (_what: string, capacity: ProbeDevicePollCapacity | null) => {
      readCapacity.mockResolvedValue(capacity);
      (ProbeService.findBy as unknown as Mock).mockResolvedValueOnce([
        behindProbe(FIRST),
      ] as never);

      const entries: Array<InstallationHealthProbeBehind> =
        await GlobalProbesBehind.read({ withDevicePollCapacity: true });

      const devices: InstallationHealthProbeBehind | undefined = entryFor(
        entries,
        FIRST,
        ProbeBehindWork.DevicePolls,
      );
      expect(devices).toBeDefined();
      expect(Object.keys(devices!)).not.toContain("capacity");
    },
  );

  test("the entries are the same ones, with or without what the probes need", async () => {
    (ProbeService.findBy as unknown as Mock).mockResolvedValue([
      behindProbe(FIRST),
    ] as never);

    const without: Array<InstallationHealthProbeBehind> =
      await GlobalProbesBehind.read();
    const withCapacity: Array<InstallationHealthProbeBehind> =
      await GlobalProbesBehind.read({ withDevicePollCapacity: true });

    expect(
      withCapacity.map(
        (
          entry: InstallationHealthProbeBehind,
        ): InstallationHealthProbeBehind => {
          const copy: InstallationHealthProbeBehind = { ...entry };
          delete copy.capacity;
          return copy;
        },
      ),
    ).toEqual(without);
  });
});

describe("the global probes behind, for the master admins' notifications", () => {
  test("are read without what the probes need: nothing more is read each time ServerAlerts looks", async () => {
    (ProbeService.findBy as unknown as Mock).mockResolvedValueOnce([
      behindProbe(FIRST),
    ] as never);

    const entries: Array<InstallationHealthProbeBehind> =
      await GlobalProbesBehind.read();

    expect(entries.length).toBe(2);
    for (const entry of entries) {
      expect(entry.capacity).toBeUndefined();
    }
    expect(readCapacity).not.toHaveBeenCalled();
  });
});

describe("withDevicePollCapacity", () => {
  test("an entry whose probe was not read is left as it is", async () => {
    const entry: InstallationHealthProbeBehind = {
      id: SECOND,
      name: "Probe 2222",
      since: "2026-12-03T11:20:00.000Z",
      work: ProbeBehindWork.DevicePolls,
    };

    expect(
      await GlobalProbesBehind.withDevicePollCapacity({
        behind: [entry],
        probes: [behindProbe(FIRST)],
        now: NOW,
      }),
    ).toEqual([entry]);
    expect(readCapacity).not.toHaveBeenCalled();
  });

  test("the reader is asked at the time given", async () => {
    const probe: Probe = behindProbe(FIRST);

    await GlobalProbesBehind.withDevicePollCapacity({
      behind: GlobalProbesBehind.fromProbes([probe]),
      probes: [probe],
      now: NOW,
    });

    expect(readCapacity.mock.calls[0]![0].now).toBe(NOW);
  });
});
