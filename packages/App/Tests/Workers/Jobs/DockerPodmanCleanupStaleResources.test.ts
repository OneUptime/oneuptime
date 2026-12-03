import DockerHost from "Common/Models/DatabaseModels/DockerHost";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import { HostStaleCutoff } from "Common/Server/Utils/Database/HostInventorySweep";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";

/*
 * Docker:CleanupStaleResources and Podman:CleanupStaleResources (#12362).
 *
 * Each connected host cost a DELETE, a COUNT and an ORM update of the host
 * every five minutes. Now a page of up to 10,000 connected hosts costs one
 * DELETE of every host's stale rows, each against a cutoff anchored to that
 * host's own lastSeenAt, and one UPDATE of the counts that moved. Pinned
 * here for both jobs, with the services mocked:
 *
 *   - disconnected hosts are marked first, and only connected ones swept;
 *   - one page is one sweep and one count refresh, whatever its size, and
 *     10,001 hosts are two of each;
 *   - each host's cutoff comes from its own lastSeenAt, or the clock;
 *   - a failed sweep does not stop the count refresh, a failed refresh
 *     does not stop the next page, and nothing is thrown.
 *
 * The statements themselves are pinned in Common's HostInventorySweep
 * tests, and on Postgres in DockerHostReRegisterPostgres.
 */

type CronHandler = () => Promise<void>;

const mockCapturedJobs: Record<string, CronHandler> = {};

jest.mock("../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, _options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
      },
    ),
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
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

function mockHostService(): unknown {
  return {
    __esModule: true,
    default: {
      markDisconnectedHosts: jest.fn(),
      findBy: jest.fn(),
    },
  };
}

function mockResourceService(): unknown {
  return {
    __esModule: true,
    default: {
      getStaleThresholdDate: jest.fn(),
      deleteStaleForHosts: jest.fn(),
      refreshContainerCountsForHosts: jest.fn(),
    },
  };
}

jest.mock("Common/Server/Services/DockerHostService", mockHostService);
jest.mock("Common/Server/Services/DockerResourceService", mockResourceService);
jest.mock("Common/Server/Services/PodmanHostService", mockHostService);
jest.mock("Common/Server/Services/PodmanResourceService", mockResourceService);

import DockerHostService from "Common/Server/Services/DockerHostService";
import DockerResourceService from "Common/Server/Services/DockerResourceService";
import PodmanHostService from "Common/Server/Services/PodmanHostService";
import PodmanResourceService from "Common/Server/Services/PodmanResourceService";
import logger from "Common/Server/Utils/Logger";

// Imported for their side effect: RunCron (mocked above) records the handlers.
import "../../../FeatureSet/Workers/Jobs/Docker/CleanupStaleResources";
import "../../../FeatureSet/Workers/Jobs/Podman/CleanupStaleResources";

interface HostServiceMock {
  markDisconnectedHosts: jest.Mock;
  findBy: jest.Mock;
}

interface ResourceServiceMock {
  getStaleThresholdDate: jest.Mock;
  deleteStaleForHosts: jest.Mock;
  refreshContainerCountsForHosts: jest.Mock;
}

interface LoggerMock {
  debug: jest.Mock;
  error: jest.Mock;
}

interface Pillar {
  jobName: string;
  hostService: HostServiceMock;
  resourceService: ResourceServiceMock;
  makeHost: () => DockerHost | PodmanHost;
}

const PILLARS: Array<Pillar> = [
  {
    jobName: "Docker:CleanupStaleResources",
    hostService: DockerHostService as unknown as HostServiceMock,
    resourceService: DockerResourceService as unknown as ResourceServiceMock,
    makeHost: (): DockerHost => {
      return new DockerHost();
    },
  },
  {
    jobName: "Podman:CleanupStaleResources",
    hostService: PodmanHostService as unknown as HostServiceMock,
    resourceService: PodmanResourceService as unknown as ResourceServiceMock,
    makeHost: (): PodmanHost => {
      return new PodmanHost();
    },
  },
];

const mockedLogger: LoggerMock = logger as unknown as LoggerMock;
const THRESHOLD_MS: number = 15 * 60 * 1000;
const NOW: Date = new Date("2026-12-03T10:00:00.000Z");

describe.each(PILLARS)("$jobName", (pillar: Pillar) => {
  function host(data: {
    id?: ObjectID | undefined;
    lastSeenAt?: Date | undefined;
  }): DockerHost | PodmanHost {
    const row: DockerHost | PodmanHost = pillar.makeHost();
    if (data.id) {
      row._id = data.id.toString();
    }
    if (data.lastSeenAt) {
      row.lastSeenAt = data.lastSeenAt;
    }
    return row;
  }

  function hosts(count: number): Array<DockerHost | PodmanHost> {
    return Array.from({ length: count }, (): DockerHost | PodmanHost => {
      return host({ id: ObjectID.generate(), lastSeenAt: NOW });
    });
  }

  function sweeps(): Array<Array<HostStaleCutoff>> {
    return pillar.resourceService.deleteStaleForHosts.mock.calls.map(
      (call: Array<unknown>): Array<HostStaleCutoff> => {
        return call[0] as Array<HostStaleCutoff>;
      },
    );
  }

  function refreshes(): Array<Array<string>> {
    return pillar.resourceService.refreshContainerCountsForHosts.mock.calls.map(
      (call: Array<unknown>): Array<string> => {
        return (call[0] as Array<ObjectID>).map((id: ObjectID): string => {
          return id.toString();
        });
      },
    );
  }

  async function tick(): Promise<void> {
    const handler: CronHandler | undefined = mockCapturedJobs[pillar.jobName];
    if (!handler) {
      throw new Error(`${pillar.jobName} was not registered.`);
    }
    await handler();
  }

  beforeEach(() => {
    jest.resetAllMocks();
    pillar.hostService.markDisconnectedHosts.mockResolvedValue(undefined);
    pillar.hostService.findBy.mockResolvedValue([]);
    pillar.resourceService.getStaleThresholdDate.mockImplementation(
      (anchor?: Date): Date => {
        return new Date((anchor || NOW).getTime() - THRESHOLD_MS);
      },
    );
    pillar.resourceService.deleteStaleForHosts.mockResolvedValue(0);
    pillar.resourceService.refreshContainerCountsForHosts.mockResolvedValue(0);
  });

  test("marks disconnected hosts first, then sweeps only the connected ones, as root", async () => {
    await tick();

    expect(pillar.hostService.markDisconnectedHosts).toHaveBeenCalledTimes(1);
    expect(
      pillar.hostService.markDisconnectedHosts.mock.invocationCallOrder[0],
    ).toBeLessThan(pillar.hostService.findBy.mock.invocationCallOrder[0]!);

    const query: Record<string, unknown> = pillar.hostService.findBy.mock
      .calls[0]![0] as Record<string, unknown>;
    expect(query["query"]).toEqual({ otelCollectorStatus: "connected" });
    expect(query["props"]).toEqual({ isRoot: true });
    expect(query["limit"]).toBe(LIMIT_MAX);
  });

  test("sweeps nothing and refreshes nothing when no host is connected", async () => {
    await tick();

    expect(pillar.resourceService.deleteStaleForHosts).not.toHaveBeenCalled();
    expect(
      pillar.resourceService.refreshContainerCountsForHosts,
    ).not.toHaveBeenCalled();
  });

  test("a page of hosts is one sweep and one count refresh, each host against its own lastSeenAt", async () => {
    const seenA: Date = new Date("2026-12-03T09:58:00.000Z");
    const seenB: Date = new Date("2026-12-03T09:40:00.000Z");
    const idA: ObjectID = ObjectID.generate();
    const idB: ObjectID = ObjectID.generate();
    const idC: ObjectID = ObjectID.generate();
    pillar.hostService.findBy.mockResolvedValue([
      host({ id: idA, lastSeenAt: seenA }),
      host({ id: idB, lastSeenAt: seenB }),
      host({ id: idC }),
      host({ id: undefined, lastSeenAt: NOW }),
    ]);

    await tick();

    expect(sweeps()).toHaveLength(1);
    expect(
      sweeps()[0]!.map((cutoff: HostStaleCutoff): Array<string | number> => {
        return [cutoff.hostId.toString(), cutoff.olderThan.getTime()];
      }),
    ).toEqual([
      [idA.toString(), seenA.getTime() - THRESHOLD_MS],
      [idB.toString(), seenB.getTime() - THRESHOLD_MS],
      // No lastSeenAt yet: the clock.
      [idC.toString(), NOW.getTime() - THRESHOLD_MS],
    ]);
    expect(refreshes()).toEqual([
      [idA.toString(), idB.toString(), idC.toString()],
    ]);
  });

  test("10,001 connected hosts are two sweeps and two count refreshes, not 30,003 statements", async () => {
    pillar.hostService.findBy
      .mockResolvedValueOnce(hosts(LIMIT_MAX))
      .mockResolvedValueOnce(hosts(1));

    await tick();

    expect(pillar.hostService.findBy).toHaveBeenCalledTimes(2);
    expect(
      sweeps().map((sweep: Array<HostStaleCutoff>): number => {
        return sweep.length;
      }),
    ).toEqual([LIMIT_MAX, 1]);
    expect(
      refreshes().map((ids: Array<string>): number => {
        return ids.length;
      }),
    ).toEqual([LIMIT_MAX, 1]);
  });

  test("a failed sweep is logged and the counts are still refreshed; a failed refresh does not stop the next page", async () => {
    pillar.hostService.findBy
      .mockResolvedValueOnce(hosts(LIMIT_MAX))
      .mockResolvedValueOnce(hosts(1));
    pillar.resourceService.deleteStaleForHosts.mockRejectedValueOnce(
      new Error("postgres down"),
    );
    pillar.resourceService.refreshContainerCountsForHosts.mockRejectedValueOnce(
      new Error("deadlock detected"),
    );

    await expect(tick()).resolves.toBeUndefined();

    expect(pillar.resourceService.deleteStaleForHosts).toHaveBeenCalledTimes(2);
    expect(
      pillar.resourceService.refreshContainerCountsForHosts,
    ).toHaveBeenCalledTimes(2);
    expect(mockedLogger.error).toHaveBeenCalledTimes(2);
    expect(mockedLogger.error).toHaveBeenCalledWith(
      expect.stringContaining("postgres down"),
    );
    expect(mockedLogger.error).toHaveBeenCalledWith(
      expect.stringContaining("deadlock detected"),
    );
  });

  test("reports what it pruned in one debug line, and nothing when it pruned nothing", async () => {
    pillar.hostService.findBy.mockResolvedValue(hosts(3));
    pillar.resourceService.deleteStaleForHosts.mockResolvedValueOnce(7);

    await tick();

    expect(mockedLogger.debug).toHaveBeenCalledTimes(1);
    expect(mockedLogger.debug).toHaveBeenCalledWith(
      expect.stringContaining("pruned 7 "),
    );

    jest.clearAllMocks();
    pillar.resourceService.deleteStaleForHosts.mockResolvedValue(0);
    await tick();

    expect(mockedLogger.debug).not.toHaveBeenCalled();
  });
});
