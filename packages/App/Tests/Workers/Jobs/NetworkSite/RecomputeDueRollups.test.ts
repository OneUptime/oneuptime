import { QueueJob } from "Common/Server/Infrastructure/Queue";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import ObjectID from "Common/Types/ObjectID";
import fs from "fs";
import path from "path";

/*
 * NetworkSite:RecomputeDueRollups, a project's network site rollup job
 * (#12355): monitor status changes mark their devices' sites due
 * (NetworkSiteRollupQueue), and this job rolls those sites and the sites
 * above them up - NetworkSiteService.recomputeDueRollups, whose suites in
 * Common (NetworkSiteRollupCoalescing.test.ts, NetworkSiteService.test.ts)
 * pin the rollups, their order, the deadline and the failures. This one
 * pins the job's wiring: its name, that the Worker loads it, which project
 * it rolls up, its deadline, and that a job that names no project is
 * dropped.
 */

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

const mockRecomputeDueRollups: jest.Mock = jest.fn();

jest.mock("Common/Server/Services/NetworkSiteService", () => {
  return {
    __esModule: true,
    default: {
      recomputeDueRollups: (...args: Array<unknown>) => {
        return mockRecomputeDueRollups(...args);
      },
    },
  };
});

import JobDictionary from "../../../../FeatureSet/Workers/Utils/JobDictionary";
import { recomputeDueNetworkSiteRollups } from "../../../../FeatureSet/Workers/Jobs/NetworkSite/RecomputeDueRollups";
import logger from "Common/Server/Utils/Logger";
import { NETWORK_SITE_ROLLUP_JOB } from "Common/Server/Utils/NetworkSite/NetworkSiteRollupQueue";

const PROJECT_ID: string = "22222222-2222-4222-8222-222222222222";

function job(data: { projectId?: unknown }): QueueJob {
  return {
    data: data.projectId === undefined ? {} : { projectId: data.projectId },
    opts: { attempts: 3 },
    attemptsMade: 0,
  } as unknown as QueueJob;
}

beforeEach(() => {
  jest.clearAllMocks();
  mockRecomputeDueRollups.mockReset();
  mockRecomputeDueRollups.mockResolvedValue({ rolledUp: 4, notReached: [] });
});

describe("NetworkSite:RecomputeDueRollups", () => {
  it("is a Worker queue job under the name the queue adds it with", () => {
    expect(NETWORK_SITE_ROLLUP_JOB).toBe("NetworkSite:RecomputeDueRollups");
    expect(JobDictionary.has(NETWORK_SITE_ROLLUP_JOB)).toBe(true);
    expect(JobDictionary.getJobFunction(NETWORK_SITE_ROLLUP_JOB)).toBe(
      recomputeDueNetworkSiteRollups,
    );
  });

  it("is loaded by the Worker, whose import registers it", () => {
    const indexSource: string = fs.readFileSync(
      path.join(__dirname, "../../../../FeatureSet/Workers/Index.ts"),
      { encoding: "utf-8" },
    );

    expect(indexSource).toMatch(
      /^\s*import\s+["']\.\/Jobs\/NetworkSite\/RecomputeDueRollups["']\s*;?\s*$/m,
    );
  });

  it("rolls up the due sites of the project the job names, with its deadline", async () => {
    const deadline: JobDeadline = new JobDeadline({
      endsAt: new Date(Date.now() + 60_000),
    });

    await recomputeDueNetworkSiteRollups(
      job({ projectId: PROJECT_ID }),
      deadline,
    );

    expect(mockRecomputeDueRollups).toHaveBeenCalledTimes(1);

    const [args]: Array<any> = mockRecomputeDueRollups.mock.calls[0]!;

    expect(args.projectId).toBeInstanceOf(ObjectID);
    expect(args.projectId.toString()).toBe(PROJECT_ID);
    expect(args.deadline).toBe(deadline);
  });

  it("runs without a time limit when it is handed no deadline", async () => {
    await recomputeDueNetworkSiteRollups(job({ projectId: PROJECT_ID }));

    const deadline: JobDeadline =
      mockRecomputeDueRollups.mock.calls[0]![0].deadline;

    expect(deadline.hasPassed()).toBe(false);
  });

  it("drops a job that does not say which project it is for", async () => {
    await recomputeDueNetworkSiteRollups(job({}));
    await recomputeDueNetworkSiteRollups(job({ projectId: 42 }));
    await recomputeDueNetworkSiteRollups(job({ projectId: "" }));
    await recomputeDueNetworkSiteRollups(undefined);

    expect(mockRecomputeDueRollups).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledTimes(4);
  });

  it("fails, for BullMQ to try again, when the due sites cannot be read", async () => {
    mockRecomputeDueRollups.mockRejectedValue(
      new Error("Valkey is not connected"),
    );

    await expect(
      recomputeDueNetworkSiteRollups(job({ projectId: PROJECT_ID })),
    ).rejects.toThrow("Valkey is not connected");
  });
});
