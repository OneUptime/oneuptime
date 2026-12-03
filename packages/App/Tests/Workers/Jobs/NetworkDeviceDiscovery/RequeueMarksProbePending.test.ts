import NetworkDeviceDiscoveryScan from "Common/Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import NetworkDeviceDiscoveryScanService from "Common/Server/Services/NetworkDeviceDiscoveryScanService";
import ObjectID from "Common/Types/ObjectID";
import ProbePendingWorkHints from "Common/Server/Utils/Probe/ProbePendingWorkHints";
import { ProbePendingWorkFeature } from "Common/Types/Probe/ProbePendingWork";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

/*
 * A RECURRING SCAN QUEUED AGAIN REACHES ITS PROBE IN SECONDS (OneUptime
 * issue #12300).
 *
 * A probe told it has no discovery scans waiting skips its scan fetches
 * until its fallback poll, five minutes on. The requeue worker queues a
 * recurring scan's next run, so it marks the discovery hint of the scan's
 * probe pending once the scan is queued, and the probe fetches it within
 * seconds.
 */

type CronHandler = () => Promise<void>;

const mockCapturedJobs: Record<string, CronHandler> = {};

jest.mock(
  "../../../../FeatureSet/Workers/Utils/Cron",
  (): { __esModule: boolean; default: ReturnType<typeof jest.fn> } => {
    return {
      __esModule: true,
      default: jest.fn(
        (
          jobName: string,
          _options: unknown,
          runFunction: CronHandler,
        ): void => {
          mockCapturedJobs[jobName] = runFunction;
        },
      ) as unknown as ReturnType<typeof jest.fn>,
    };
  },
);

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      error: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/NetworkDeviceDiscoveryScanService", () => {
  return {
    __esModule: true,
    default: {
      findAllBy: jest.fn(),
      updateOneById: jest.fn(),
      getRepository: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Probe/ProbePendingWorkHints", () => {
  return {
    __esModule: true,
    default: {
      markPendingWithoutWaiting: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/ProbeService", () => {
  return {
    __esModule: true,
    default: {
      findOneById: jest.fn(),
    },
  };
});

// Imported for its side effect: the RunCron mock records the handler.
import "../../../../FeatureSet/Workers/Jobs/NetworkDeviceDiscovery/RequeueRecurringScans";

type MockedScanService = {
  findAllBy: jest.Mock;
  updateOneById: jest.Mock;
};

const scanService: MockedScanService =
  NetworkDeviceDiscoveryScanService as unknown as MockedScanService;

const hints: { markPendingWithoutWaiting: jest.Mock } =
  ProbePendingWorkHints as unknown as { markPendingWithoutWaiting: jest.Mock };

const OFFICE_PROBE_ID: ObjectID = new ObjectID(
  "12300000-0000-4000-8000-0000000000a1",
);

async function runTick(): Promise<void> {
  const handler: CronHandler | undefined =
    mockCapturedJobs["NetworkDeviceDiscovery:RequeueRecurringScans"];

  if (!handler) {
    throw new Error(
      "NetworkDeviceDiscovery:RequeueRecurringScans did not register a cron handler.",
    );
  }

  await handler();
}

function dueScan(
  id: string,
  probeId: ObjectID | undefined,
): NetworkDeviceDiscoveryScan {
  const scan: NetworkDeviceDiscoveryScan = new NetworkDeviceDiscoveryScan(
    new ObjectID(id),
  );
  scan.name = "Core switches";
  scan.cidr = "10.0.0.0/24";

  if (probeId) {
    scan.probeId = probeId;
  }

  return scan;
}

beforeEach(() => {
  jest.clearAllMocks();
  scanService.updateOneById.mockResolvedValue(undefined as never);
});

describe("the requeue worker marks the probe of each scan it queues", () => {
  test("reads the scan's probe with it, and marks the discovery hint once the scan is queued", async () => {
    const order: Array<string> = [];
    scanService.updateOneById.mockImplementation((async () => {
      order.push("queued");
    }) as never);
    hints.markPendingWithoutWaiting.mockImplementation(() => {
      order.push("marked");
    });

    /*
     * The tick's three reads, in order: scans stranded In Progress (none),
     * recurring scans whose next run is due (two), and scans nobody has
     * claimed (none).
     */
    scanService.findAllBy
      .mockResolvedValueOnce([] as never)
      .mockResolvedValueOnce([
        dueScan("12300000-0000-4000-8000-0000000000d1", OFFICE_PROBE_ID),
        dueScan("12300000-0000-4000-8000-0000000000d2", OFFICE_PROBE_ID),
      ] as never)
      .mockResolvedValue([] as never);

    await runTick();

    const dueRead: { select: Record<string, boolean> } = scanService.findAllBy
      .mock.calls[1]![0] as { select: Record<string, boolean> };
    expect(dueRead.select["probeId"]).toBe(true);

    expect(hints.markPendingWithoutWaiting).toHaveBeenCalledTimes(2);
    for (const call of hints.markPendingWithoutWaiting.mock.calls) {
      expect(String(call[0])).toBe(OFFICE_PROBE_ID.toString());
      expect(call[1]).toBe(ProbePendingWorkFeature.DiscoveryScans);
    }
    expect(order).toEqual(["queued", "marked", "queued", "marked"]);
  });

  test("nothing due: nothing marked", async () => {
    scanService.findAllBy.mockResolvedValue([] as never);

    await runTick();

    expect(hints.markPendingWithoutWaiting).not.toHaveBeenCalled();
  });
});
