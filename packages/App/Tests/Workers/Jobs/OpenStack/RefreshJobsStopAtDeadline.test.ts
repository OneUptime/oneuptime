import JobDeadline, {
  JOB_DEADLINE_GRACE_MS,
} from "Common/Server/Utils/JobDeadline";
import ObjectID from "Common/Types/ObjectID";
import { EVERY_FIFTEEN_MINUTE, EVERY_TWO_MINUTES } from "Common/Utils/CronTime";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE OPENSTACK REFRESHES STOP AT THEIR DEADLINE (#12154).
 *
 * OpenStack:RefreshCapacity runs every 2 minutes and used to have the
 * 5-minute default limit and no deadline: a run that went past 2 minutes
 * was failed and went on through every cloud, and the next run started
 * beside it. OpenStack:RefreshUsage had the same shape every 15 minutes.
 * Now each starts no cloud once its deadline has passed, its limit ends,
 * grace included, before its next run, and the next run starts with the
 * clouds this one did not reach. Where the last run was is kept in Valkey:
 * here, in a map.
 */

type CronHandler = (deadline?: JobDeadline) => Promise<void>;

interface CronOptions {
  schedule: string;
  runOnStartup: boolean;
  timeoutInMS?: number;
}

const mockCapturedJobs: Record<string, CronHandler> = {};
const mockCapturedOptions: Record<string, CronOptions> = {};
const mockCursors: Map<string, string> = new Map<string, string>();

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(
      (jobName: string, options: unknown, runFunction: CronHandler): void => {
        mockCapturedJobs[jobName] = runFunction;
        mockCapturedOptions[jobName] = options as CronOptions;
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

jest.mock("Common/Server/Infrastructure/GlobalCache", () => {
  return {
    __esModule: true,
    default: {
      getString: jest.fn(
        async (_namespace: string, key: string): Promise<string | null> => {
          return mockCursors.get(key) || null;
        },
      ),
      setString: jest.fn(
        async (_namespace: string, key: string, value: string) => {
          mockCursors.set(key, value);
        },
      ),
    },
  };
});

jest.mock("Common/Server/Services/OpenStackCloudService", () => {
  return { __esModule: true, default: { findBy: jest.fn() } };
});

jest.mock("Common/Server/Utils/OpenStack/OpenStackCapacityRefresh", () => {
  return { __esModule: true, default: { refresh: jest.fn(), save: jest.fn() } };
});

jest.mock("Common/Server/Utils/OpenStack/OpenStackUsageRefresh", () => {
  return { __esModule: true, default: { refresh: jest.fn() } };
});

jest.mock("Common/Server/Utils/OpenStack/OpenStackBudgetEvaluator", () => {
  return { __esModule: true, default: { evaluateCloud: jest.fn() } };
});

jest.mock(
  "../../../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService",
  () => {
    return { __esModule: true, default: { addMetricIngestJob: jest.fn() } };
  },
);

import logger from "Common/Server/Utils/Logger";
import OpenStackCloudService from "Common/Server/Services/OpenStackCloudService";
import OpenStackCapacityRefresh from "Common/Server/Utils/OpenStack/OpenStackCapacityRefresh";
import { OpenStackCapacityHost } from "Common/Types/OpenStack/OpenStackCapacity";
import { buildOpenStackCapacityResourceMetrics } from "Common/Types/OpenStack/OpenStackCapacitySeries";
import {
  OpenStackCapacitySnapshot,
  buildOpenStackCapacitySnapshot,
} from "Common/Types/OpenStack/OpenStackCapacitySnapshot";
import TelemetryQueueService from "../../../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import { expectQueuedAsPlainJson } from "../../../Telemetry/Helpers/QueuedPlainJson";
import OpenStackUsageRefresh from "Common/Server/Utils/OpenStack/OpenStackUsageRefresh";
import OpenStackBudgetEvaluator from "Common/Server/Utils/OpenStack/OpenStackBudgetEvaluator";
import OpenStackCloud from "Common/Models/DatabaseModels/OpenStackCloud";
import { OpenStackSpendSnapshot } from "Common/Types/OpenStack/OpenStackSpendSnapshot";
import {
  REFRESH_OPENSTACK_CAPACITY_JOB_NAME,
  REFRESH_OPENSTACK_CAPACITY_TIME_LIMIT_MS,
} from "../../../../FeatureSet/Workers/Jobs/OpenStack/RefreshCapacity";
import {
  REFRESH_OPENSTACK_USAGE_JOB_NAME,
  REFRESH_OPENSTACK_USAGE_TIME_LIMIT_MS,
} from "../../../../FeatureSet/Workers/Jobs/OpenStack/RefreshUsage";

const cloudsMock: jest.Mocked<typeof OpenStackCloudService> = jest.mocked(
  OpenStackCloudService,
);
const capacityMock: jest.Mocked<typeof OpenStackCapacityRefresh> = jest.mocked(
  OpenStackCapacityRefresh,
);
const usageMock: jest.Mocked<typeof OpenStackUsageRefresh> = jest.mocked(
  OpenStackUsageRefresh,
);
const budgetsMock: jest.Mocked<typeof OpenStackBudgetEvaluator> = jest.mocked(
  OpenStackBudgetEvaluator,
);

// In the order the runs go through them: by id.
const CLOUD_IDS: Array<string> = [
  "1a000000-0000-4000-8000-000000000001",
  "2b000000-0000-4000-8000-000000000002",
  "3c000000-0000-4000-8000-000000000003",
  "4d000000-0000-4000-8000-000000000004",
];
const PROJECT_ID: ObjectID = new ObjectID(
  "9f000000-0000-4000-8000-000000000009",
);

// Clouds never read before: no capacity or spend snapshot, usage reading or price list.
function clouds(): Array<OpenStackCloud> {
  // Not in id order, as Postgres may hand them back.
  return [CLOUD_IDS[2], CLOUD_IDS[0], CLOUD_IDS[3], CLOUD_IDS[1]].map(
    (id: string | undefined, index: number): OpenStackCloud => {
      const cloud: OpenStackCloud = new OpenStackCloud();

      if (id) {
        cloud._id = id;
      }

      cloud.projectId = PROJECT_ID;
      cloud.name = `cloud-${index}`;
      return cloud;
    },
  );
}

// What a refresh of a cloud with nothing in it answers.
const EMPTY_CAPACITY_SNAPSHOT: OpenStackCapacitySnapshot =
  buildOpenStackCapacitySnapshot({
    hosts: [],
    flavors: [],
    pools: [],
    now: new Date("2026-11-10T00:00:00.000Z"),
  });

const EMPTY_SPEND_SNAPSHOT: OpenStackSpendSnapshot = {
  readAt: "2026-11-10T00:00:00.000Z",
  month: "2026-11",
  currency: null,
  source: "usage-only",
  projectCount: 0,
  projectsRatedByCloudKitty: 0,
  cloudKittyReadAt: null,
  projectsPartlyPriced: 0,
  thisMonth: null,
  lastMonth: null,
  onCourseFor: null,
  usage: {
    instanceHours: 0,
    shutOffInstanceHours: 0,
    unknownFlavorHours: 0,
    vcpuHours: 0,
    memoryGbHours: 0,
    volumeGbHours: 0,
    floatingIpHours: 0,
    imageGbHours: 0,
    snapshotGbHours: 0,
  },
  lastMonthUsage: null,
  comparison: null,
  coverage: { firstReadAt: null, countedHours: 0, notCountedHours: 0 },
  lastMonthCoverage: null,
  byFlavor: [],
  flavorCount: 0,
  byVolumeType: [],
  volumeTypeCount: 0,
  domains: [],
  domainCount: 0,
  growers: [],
  days: [],
  months: [],
  monthAtLastMidnight: null,
  waste: null,
  wasteReadAt: null,
};

// The call each cloud's work starts with, in either job.
type RefreshMock =
  | jest.MockedFunction<typeof OpenStackCapacityRefresh.refresh>
  | jest.MockedFunction<typeof OpenStackUsageRefresh.refresh>;

// The clouds a refresh was called for, in the order called.
function cloudsRefreshed(refresh: RefreshMock): Array<string> {
  return refresh.mock.calls.map((call: Array<unknown>): string => {
    return (
      call[0] as { openStackCloudId: ObjectID }
    ).openStackCloudId.toString();
  });
}

beforeEach(() => {
  jest.clearAllMocks();
  mockCursors.clear();
  cloudsMock.findBy.mockResolvedValue(clouds());
  capacityMock.refresh.mockResolvedValue({
    snapshot: EMPTY_CAPACITY_SNAPSHOT,
    resourceMetrics: [],
  });
  capacityMock.save.mockResolvedValue(undefined);
  usageMock.refresh.mockResolvedValue({
    wasSaved: true,
    snapshot: EMPTY_SPEND_SNAPSHOT,
    projects: [],
    rowsWritten: 0,
  });
  // No budget to evaluate: the job reads nothing back from it.
  budgetsMock.evaluateCloud.mockResolvedValue(0);
});

interface RefreshJob {
  name: string;
  schedule: string;
  periodInMs: number;
  timeLimitInMs: number;
  // The call each cloud's work starts with.
  refresh: () => RefreshMock;
  // Has that call run `before` for the cloud, then answer as for a cloud with nothing in it.
  answer: (before: (openStackCloudId: ObjectID) => void) => void;
}

const JOBS: Array<RefreshJob> = [
  {
    name: REFRESH_OPENSTACK_CAPACITY_JOB_NAME,
    schedule: EVERY_TWO_MINUTES,
    periodInMs: 2 * 60 * 1000,
    timeLimitInMs: REFRESH_OPENSTACK_CAPACITY_TIME_LIMIT_MS,
    refresh: (): RefreshMock => {
      return capacityMock.refresh;
    },
    answer: (before: (openStackCloudId: ObjectID) => void): void => {
      capacityMock.refresh.mockImplementation(
        async (data: { openStackCloudId: ObjectID }) => {
          before(data.openStackCloudId);

          return { snapshot: EMPTY_CAPACITY_SNAPSHOT, resourceMetrics: [] };
        },
      );
    },
  },
  {
    name: REFRESH_OPENSTACK_USAGE_JOB_NAME,
    schedule: EVERY_FIFTEEN_MINUTE,
    periodInMs: 15 * 60 * 1000,
    timeLimitInMs: REFRESH_OPENSTACK_USAGE_TIME_LIMIT_MS,
    refresh: (): RefreshMock => {
      return usageMock.refresh;
    },
    answer: (before: (openStackCloudId: ObjectID) => void): void => {
      usageMock.refresh.mockImplementation(
        async (data: { openStackCloudId: ObjectID }) => {
          before(data.openStackCloudId);

          return {
            snapshot: EMPTY_SPEND_SNAPSHOT,
            wasSaved: true,
            projects: [],
            rowsWritten: 0,
          };
        },
      );
    },
  },
];

describe.each(JOBS)("$name", (job: RefreshJob) => {
  test("has a time limit that ends, its grace included, before the next run starts", () => {
    expect(mockCapturedOptions[job.name]).toEqual({
      schedule: job.schedule,
      runOnStartup: false,
      timeoutInMS: job.timeLimitInMs,
    });
    expect(job.timeLimitInMs + JOB_DEADLINE_GRACE_MS).toBeLessThanOrEqual(
      job.periodInMs,
    );
  });

  test("starts no cloud once its deadline has passed", async () => {
    const deadline: JobDeadline = new JobDeadline();
    deadline.end();

    await mockCapturedJobs[job.name]!(deadline);

    expect(job.refresh()).not.toHaveBeenCalled();
    expect(capacityMock.save).not.toHaveBeenCalled();
    expect(budgetsMock.evaluateCloud).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledWith(
      `${job.name}: started 0 of 4 before its deadline passed; its next run carries on with the rest.`,
    );
  });

  test("finishes the cloud in flight as the deadline passes, and the next run starts with the next cloud", async () => {
    const deadline: JobDeadline = new JobDeadline();
    let refreshes: number = 0;

    job.answer((): void => {
      refreshes++;

      if (refreshes === 2) {
        deadline.end();
      }
    });

    await mockCapturedJobs[job.name]!(deadline);

    expect(cloudsRefreshed(job.refresh())).toEqual([
      CLOUD_IDS[0],
      CLOUD_IDS[1],
    ]);

    // The cloud in flight was finished: saved, or its budgets checked.
    if (job.name === REFRESH_OPENSTACK_CAPACITY_JOB_NAME) {
      expect(capacityMock.save).toHaveBeenCalledTimes(2);
    } else {
      expect(budgetsMock.evaluateCloud).toHaveBeenCalledTimes(2);
    }

    job.refresh().mockClear();

    await mockCapturedJobs[job.name]!(JobDeadline.none());

    expect(cloudsRefreshed(job.refresh())).toEqual([
      CLOUD_IDS[2],
      CLOUD_IDS[3],
      CLOUD_IDS[0],
      CLOUD_IDS[1],
    ]);
  });

  test("one cloud failing costs the others nothing", async () => {
    job.answer((openStackCloudId: ObjectID): void => {
      if (openStackCloudId.toString() === CLOUD_IDS[1]) {
        throw new Error("Placement unreachable");
      }
    });

    await mockCapturedJobs[job.name]!(JobDeadline.none());

    expect(cloudsRefreshed(job.refresh())).toEqual(CLOUD_IDS);
    expect(logger.error).toHaveBeenCalledTimes(1);
  });
});

describe(`${REFRESH_OPENSTACK_CAPACITY_JOB_NAME}'s series`, () => {
  const now: Date = new Date("2026-12-03T12:00:00Z");

  function host(name: string, used: number): OpenStackCapacityHost {
    return {
      name,
      regionName: "RegionOne",
      zone: "nova",
      aggregates: [],
      state: "up",
      instanceCount: 4,
      inventories: {
        VCPU: { total: 64, reserved: 2, allocationRatio: 4, used },
        MEMORY_MB: {
          total: 262144,
          reserved: 4096,
          allocationRatio: 1.5,
          used: 131072,
        },
      },
    };
  }

  const snapshot: OpenStackCapacitySnapshot = buildOpenStackCapacitySnapshot({
    hosts: [host("compute-01", 120), host("compute-02", 40)],
    flavors: [
      {
        id: "id-m1.large",
        name: "m1.large",
        regionName: "RegionOne",
        request: {
          resources: { VCPU: 4, MEMORY_MB: 8192 },
          requiredTraits: [],
          forbiddenTraits: [],
        },
        isPublic: true,
        isDisabled: false,
        instanceCount: 12,
        placementAnswer: null,
      },
    ],
    pools: [
      {
        kind: "external-ip-pool",
        id: "net-1",
        name: "public",
        regionName: "RegionOne",
        used: 200,
        capacity: 253,
        percent: 79,
      },
    ],
    now: now,
  });

  test("are queued as OTLP JSON the job built, stored without the binary replacer (#12283)", async () => {
    capacityMock.refresh.mockImplementation(async (data: unknown) => {
      return {
        snapshot: snapshot,
        resourceMetrics: buildOpenStackCapacityResourceMetrics({
          cloudName: (data as { cloudName: string }).cloudName,
          now: now,
          snapshot: snapshot,
        }),
      };
    });

    await mockCapturedJobs[REFRESH_OPENSTACK_CAPACITY_JOB_NAME]!(
      JobDeadline.none(),
    );

    const queued: jest.Mock =
      TelemetryQueueService.addMetricIngestJob as unknown as jest.Mock;

    expect(queued).toHaveBeenCalledTimes(CLOUD_IDS.length);

    for (const call of queued.mock.calls) {
      expectQueuedAsPlainJson(call[0]);
    }
  });
});
