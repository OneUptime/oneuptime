import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import {
  EVERY_DAY,
  EVERY_FIFTEEN_MINUTE,
  EVERY_FIVE_MINUTE,
  EVERY_HOUR,
} from "Common/Utils/CronTime";
import fs from "fs";
import path from "path";
import { escapeRegExp } from "Common/Utils/RegExpEscape";
/*
 * `jest` deliberately NOT imported from @jest/globals: the `jest.Mock`
 * type annotations below must resolve to the same @types/jest global
 * namespace as the jest.fn()/jest.mock() calls (the ThreatIntelJobs pattern).
 */
import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * Data Security's schedule (Workers/Jobs/DataSecurity/DataSecurityJobs.ts)
 * registers purely as a module side effect, so the one import line in
 * Workers/Index.ts is load-bearing, and a job the dictionary does not know
 * - or knows under a name a cron also uses - fails silently. The REAL
 * RunCron, JobDictionary and queue helpers (Utils/DataSecurity/
 * DataSecurityJobs) run here; only the queue underneath them and the work
 * each job hands to - the runner, discovery, the evaluator and OneUptime
 * AI's runs - are stood in for, so what each cron queues and what each job
 * runs can be read back.
 */

const mockAddJob: jest.Mock = jest.fn(() => {
  return Promise.resolve(undefined);
});
const mockAddJobs: jest.Mock = jest.fn(() => {
  return Promise.resolve([]);
});
const mockListDiscoveryProjectIds: jest.Mock = jest.fn();
const mockListTelemetryScanProjectIds: jest.Mock = jest.fn();
const mockListEvaluationProjectIds: jest.Mock = jest.fn();
const mockListAutomaticAiProjectIds: jest.Mock = jest.fn();
const mockGetOffReasonOfServerWork: jest.Mock = jest.fn();
const mockGetOffProductOfServerWorkTable: jest.Mock = jest.fn();
const mockDueConnections: jest.Mock = jest.fn();
const mockClaimDueStores: jest.Mock = jest.fn();
const mockScanTelemetry: jest.Mock = jest.fn();
const mockScanStore: jest.Mock = jest.fn();
const mockReadConnection: jest.Mock = jest.fn();
const mockDiscoverProject: jest.Mock = jest.fn();
const mockEvaluateProject: jest.Mock = jest.fn();
const mockSuggestForStore: jest.Mock = jest.fn();
const mockListProvingProjectIds: jest.Mock = jest.fn();
const mockDiscoverDataTypes: jest.Mock = jest.fn();
const mockJudgeStore: jest.Mock = jest.fn();
const mockTuneScans: jest.Mock = jest.fn();
const mockAiEvaluateIssue: jest.Mock = jest.fn();
const mockSendOwnerNotice: jest.Mock = jest.fn();
const mockProposeStoreOwners: jest.Mock = jest.fn();
const mockProposeOwnerRules: jest.Mock = jest.fn();
const mockDraftRecords: jest.Mock = jest.fn();
const mockAssessExposure: jest.Mock = jest.fn();
const mockGroupIssues: jest.Mock = jest.fn();
const mockProposeTelemetryFixes: jest.Mock = jest.fn();

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      Telemetry: "Telemetry",
      Runbook: "Runbook",
      MarketingEvent: "MarketingEvent",
    },
    default: {
      addJob: mockAddJob,
      addJobs: mockAddJobs,
    },
  };
});

jest.mock("Common/Server/Utils/DataSecurity/DataSecurityRunner", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/DataSecurity/DataSecurityRunner",
  );

  return {
    ...actual,
    __esModule: true,
    default: {
      listDiscoveryProjectIds: mockListDiscoveryProjectIds,
      listTelemetryScanProjectIds: mockListTelemetryScanProjectIds,
      listEvaluationProjectIds: mockListEvaluationProjectIds,
      listAutomaticAiProjectIds: mockListAutomaticAiProjectIds,
      dueConnections: mockDueConnections,
      claimDueStores: mockClaimDueStores,
      scanTelemetry: mockScanTelemetry,
      scanStore: mockScanStore,
      readConnection: mockReadConnection,
    },
  };
});

jest.mock("Common/Server/Utils/DataSecurity/DataSecurityDiscovery", () => {
  return {
    __esModule: true,
    default: { discoverProject: mockDiscoverProject },
  };
});

jest.mock("Common/Server/Utils/DataSecurity/DataSecurityEvaluator", () => {
  return {
    __esModule: true,
    default: { evaluateProject: mockEvaluateProject },
  };
});

jest.mock("Common/Server/Utils/AI/DataSecurity/FieldSuggestion", () => {
  return {
    __esModule: true,
    default: { suggestForStore: mockSuggestForStore },
  };
});

/*
 * The work the later jobs hand to (#10364 - #10377): each module's own
 * exports stay, and only the class a job calls is stood in for.
 */
jest.mock("Common/Server/Utils/DataSecurity/DataTypeProving", () => {
  return {
    ...jest.requireActual("Common/Server/Utils/DataSecurity/DataTypeProving"),
    __esModule: true,
    default: { listProvingProjectIds: mockListProvingProjectIds },
  };
});

jest.mock("Common/Server/Utils/AI/DataSecurity/DataTypeDiscovery", () => {
  return {
    ...jest.requireActual(
      "Common/Server/Utils/AI/DataSecurity/DataTypeDiscovery",
    ),
    __esModule: true,
    default: { runForProject: mockDiscoverDataTypes },
  };
});

jest.mock("Common/Server/Utils/AI/DataSecurity/FindingVerdicts", () => {
  return {
    ...jest.requireActual(
      "Common/Server/Utils/AI/DataSecurity/FindingVerdicts",
    ),
    __esModule: true,
    default: { judgeStore: mockJudgeStore },
  };
});

jest.mock("Common/Server/Utils/AI/DataSecurity/DataSecurityScanTuning", () => {
  return {
    ...jest.requireActual(
      "Common/Server/Utils/AI/DataSecurity/DataSecurityScanTuning",
    ),
    __esModule: true,
    default: { proposeForProject: mockTuneScans },
  };
});

jest.mock("Common/Server/Utils/AI/DataSecurity/DataSecurityAiEngine", () => {
  return {
    ...jest.requireActual(
      "Common/Server/Utils/AI/DataSecurity/DataSecurityAiEngine",
    ),
    __esModule: true,
    default: { evaluateIssue: mockAiEvaluateIssue },
  };
});

jest.mock("Common/Server/Utils/AI/DataSecurity/DataSecurityOwnerNotice", () => {
  return {
    ...jest.requireActual(
      "Common/Server/Utils/AI/DataSecurity/DataSecurityOwnerNotice",
    ),
    __esModule: true,
    default: { send: mockSendOwnerNotice },
  };
});

jest.mock(
  "Common/Server/Utils/AI/DataSecurity/DataStoreOwnerProposalRun",
  () => {
    return {
      ...jest.requireActual(
        "Common/Server/Utils/AI/DataSecurity/DataStoreOwnerProposalRun",
      ),
      __esModule: true,
      default: { run: mockProposeStoreOwners },
    };
  },
);

jest.mock(
  "Common/Server/Utils/AI/DataSecurity/DataStoreOwnerRuleProposals",
  () => {
    return {
      ...jest.requireActual(
        "Common/Server/Utils/AI/DataSecurity/DataStoreOwnerRuleProposals",
      ),
      __esModule: true,
      default: { proposeForProject: mockProposeOwnerRules },
    };
  },
);

jest.mock(
  "Common/Server/Utils/AI/DataSecurity/RecordOfProcessingDraftRun",
  () => {
    return {
      ...jest.requireActual(
        "Common/Server/Utils/AI/DataSecurity/RecordOfProcessingDraftRun",
      ),
      __esModule: true,
      default: { run: mockDraftRecords },
    };
  },
);

jest.mock("Common/Server/Utils/AI/DataSecurity/ExposureAssessmentRun", () => {
  return {
    ...jest.requireActual(
      "Common/Server/Utils/AI/DataSecurity/ExposureAssessmentRun",
    ),
    __esModule: true,
    default: { run: mockAssessExposure },
  };
});

jest.mock("Common/Server/Utils/DataSecurity/DataSecurityIssueGrouper", () => {
  return {
    ...jest.requireActual(
      "Common/Server/Utils/DataSecurity/DataSecurityIssueGrouper",
    ),
    __esModule: true,
    default: { groupProject: mockGroupIssues },
  };
});

jest.mock(
  "Common/Server/Utils/AI/DataSecurity/TelemetryLeakFixProposals",
  () => {
    return {
      ...jest.requireActual(
        "Common/Server/Utils/AI/DataSecurity/TelemetryLeakFixProposals",
      ),
      __esModule: true,
      default: { proposeForProject: mockProposeTelemetryFixes },
    };
  },
);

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

// What is switched off on the server, as each test says (#12149).
jest.mock("Common/Server/Utils/ServerProducts/ServerProducts", () => {
  return {
    __esModule: true,
    default: {
      getOffReasonOfServerWork: mockGetOffReasonOfServerWork,
      getOffProductOfServerWorkTable: mockGetOffProductOfServerWorkTable,
    },
  };
});

// Imported AFTER the mocks; the job import comes last - its side effects are the subject.
import { QueueJob } from "Common/Server/Infrastructure/Queue";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";
import ProductKey from "Common/Types/Product/ProductKey";
import { ServerProductOffReason } from "Common/Types/Product/ServerProducts";
import { DATA_SECURITY_TURN_TIME_LIMIT_IN_MS } from "Common/Server/Utils/DataSecurity/DataSecurityRunner";
import {
  DATA_SECURITY_AI_EVALUATE_ISSUE_JOB,
  DATA_SECURITY_ASSESS_EXPOSURE_JOB,
  DATA_SECURITY_DISCOVER_DATA_TYPES_JOB,
  DATA_SECURITY_DISCOVER_PROJECT_JOB,
  DATA_SECURITY_DRAFT_RECORDS_JOB,
  DATA_SECURITY_EVALUATE_PROJECT_JOB,
  DATA_SECURITY_GROUP_ISSUES_JOB,
  DATA_SECURITY_JUDGE_FINDINGS_JOB,
  DATA_SECURITY_NOTIFY_OWNERS_JOB,
  DATA_SECURITY_PROPOSE_OWNER_RULES_JOB,
  DATA_SECURITY_PROPOSE_STORE_OWNERS_JOB,
  DATA_SECURITY_PROPOSE_TELEMETRY_FIXES_JOB,
  DATA_SECURITY_READ_CONNECTION_JOB,
  DATA_SECURITY_SCAN_STORE_JOB,
  DATA_SECURITY_SCAN_TELEMETRY_JOB,
  DATA_SECURITY_SUGGEST_FIELD_TYPES_JOB,
  DATA_SECURITY_TUNE_SCANS_JOB,
} from "Common/Server/Utils/DataSecurity/DataSecurityJobs";
import JobDictionary from "../../FeatureSet/Workers/Utils/JobDictionary";
import "../../FeatureSet/Workers/Jobs/DataSecurity/DataSecurityJobs";

// Snapshotted at import time; registration happens exactly once.
const registrationAddJobCalls: Array<Array<unknown>> =
  mockAddJob.mock.calls.map((call: Array<unknown>) => {
    return [...call];
  });

const mockedLogger: { error: jest.Mock } = logger as unknown as {
  error: jest.Mock;
};

const PROJECT_A: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const PROJECT_B: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const STORE_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const CONNECTION_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);

const MINUTE_IN_MS: number = 60 * 1000;

interface CronCase {
  name: string;
  schedule: string;
  timeoutInMs: number;
}

const CRONS: Array<CronCase> = [
  {
    name: "DataSecurity:Discover",
    schedule: EVERY_FIFTEEN_MINUTE,
    timeoutInMs: 14 * MINUTE_IN_MS,
  },
  {
    name: "DataSecurity:ReadDueConnections",
    schedule: EVERY_HOUR,
    timeoutInMs: 10 * MINUTE_IN_MS,
  },
  {
    name: "DataSecurity:ScanDueStores",
    schedule: EVERY_FIVE_MINUTE,
    timeoutInMs: 4 * MINUTE_IN_MS,
  },
  {
    name: "DataSecurity:ScanTelemetry",
    schedule: EVERY_HOUR,
    timeoutInMs: 10 * MINUTE_IN_MS,
  },
  {
    name: "DataSecurity:EvaluateAll",
    schedule: EVERY_DAY,
    timeoutInMs: 10 * MINUTE_IN_MS,
  },
  // The drafts of the project's own data types whose proving time ran out (#10371).
  {
    name: "DataSecurity:DecideDataTypes",
    schedule: EVERY_HOUR,
    timeoutInMs: 10 * MINUTE_IN_MS,
  },
  // Owners for the stores new today (#10374).
  {
    name: "DataSecurity:ProposeStoreOwners",
    schedule: EVERY_DAY,
    timeoutInMs: 10 * MINUTE_IN_MS,
  },
  // Each project's record of processing, drafted (#10375).
  {
    name: "DataSecurity:DraftRecordsOfProcessing",
    schedule: EVERY_DAY,
    timeoutInMs: 10 * MINUTE_IN_MS,
  },
];

const QUEUE_JOBS: Array<{ name: string; timeoutInMs: number }> = [
  { name: DATA_SECURITY_DISCOVER_PROJECT_JOB, timeoutInMs: 10 * MINUTE_IN_MS },
  {
    name: DATA_SECURITY_SCAN_TELEMETRY_JOB,
    timeoutInMs: DATA_SECURITY_TURN_TIME_LIMIT_IN_MS + MINUTE_IN_MS,
  },
  { name: DATA_SECURITY_EVALUATE_PROJECT_JOB, timeoutInMs: 10 * MINUTE_IN_MS },
  {
    name: DATA_SECURITY_SCAN_STORE_JOB,
    timeoutInMs: DATA_SECURITY_TURN_TIME_LIMIT_IN_MS + MINUTE_IN_MS,
  },
  {
    name: DATA_SECURITY_READ_CONNECTION_JOB,
    timeoutInMs: DATA_SECURITY_TURN_TIME_LIMIT_IN_MS + MINUTE_IN_MS,
  },
  // One constrained call to OneUptime AI at most, inside its own 90 seconds.
  {
    name: DATA_SECURITY_SUGGEST_FIELD_TYPES_JOB,
    timeoutInMs: 5 * MINUTE_IN_MS,
  },
  {
    name: DATA_SECURITY_DISCOVER_DATA_TYPES_JOB,
    timeoutInMs: 10 * MINUTE_IN_MS,
  },
  { name: DATA_SECURITY_JUDGE_FINDINGS_JOB, timeoutInMs: 5 * MINUTE_IN_MS },
  { name: DATA_SECURITY_TUNE_SCANS_JOB, timeoutInMs: 5 * MINUTE_IN_MS },
  { name: DATA_SECURITY_AI_EVALUATE_ISSUE_JOB, timeoutInMs: 5 * MINUTE_IN_MS },
  { name: DATA_SECURITY_NOTIFY_OWNERS_JOB, timeoutInMs: 5 * MINUTE_IN_MS },
  {
    name: DATA_SECURITY_PROPOSE_STORE_OWNERS_JOB,
    timeoutInMs: 15 * MINUTE_IN_MS,
  },
  { name: DATA_SECURITY_DRAFT_RECORDS_JOB, timeoutInMs: 30 * MINUTE_IN_MS },
  { name: DATA_SECURITY_ASSESS_EXPOSURE_JOB, timeoutInMs: 5 * MINUTE_IN_MS },
  {
    name: DATA_SECURITY_PROPOSE_OWNER_RULES_JOB,
    timeoutInMs: 5 * MINUTE_IN_MS,
  },
  { name: DATA_SECURITY_GROUP_ISSUES_JOB, timeoutInMs: 10 * MINUTE_IN_MS },
  {
    name: DATA_SECURITY_PROPOSE_TELEMETRY_FIXES_JOB,
    timeoutInMs: 10 * MINUTE_IN_MS,
  },
];

// The project lists a cron may read, by the name it calls.
const PROJECT_LISTS: Record<string, jest.Mock> = {
  listDiscoveryProjectIds: mockListDiscoveryProjectIds,
  listTelemetryScanProjectIds: mockListTelemetryScanProjectIds,
  listEvaluationProjectIds: mockListEvaluationProjectIds,
  listAutomaticAiProjectIds: mockListAutomaticAiProjectIds,
  listProvingProjectIds: mockListProvingProjectIds,
};

// Which of the project lists were read since the last reset.
function listsRead(): Array<string> {
  return Object.keys(PROJECT_LISTS).filter((name: string): boolean => {
    return PROJECT_LISTS[name]!.mock.calls.length > 0;
  });
}

// What the jobs after the first six hand their work to, each stood in for.
const LATER_JOBS_WORK: Array<jest.Mock> = [
  mockDiscoverDataTypes,
  mockJudgeStore,
  mockTuneScans,
  mockAiEvaluateIssue,
  mockSendOwnerNotice,
  mockProposeStoreOwners,
  mockProposeOwnerRules,
  mockDraftRecords,
  mockAssessExposure,
  mockGroupIssues,
  mockProposeTelemetryFixes,
];

const WORKERS_DIR: string = path.resolve(__dirname, "../../FeatureSet/Workers");

function jobOf(data: Record<string, string>): QueueJob {
  return { data } as unknown as QueueJob;
}

interface BulkJob {
  jobId: string;
  jobName: string;
  data: Record<string, string>;
  options?: { deduplication?: { id: string } };
}

// What the crons queued since the last reset: [job name, payload, dedup id].
function queuedSinceReset(): Array<[string, Record<string, string>, string]> {
  const oneAtATime: Array<[string, Record<string, string>, string]> =
    mockAddJob.mock.calls.map(
      (call: Array<unknown>): [string, Record<string, string>, string] => {
        const options: { deduplication?: { id: string } } = (call[4] || {}) as {
          deduplication?: { id: string };
        };

        return [
          call[2] as string,
          call[3] as Record<string, string>,
          options.deduplication?.id || "",
        ];
      },
    );
  const together: Array<[string, Record<string, string>, string]> =
    mockAddJobs.mock.calls.flatMap(
      (
        call: Array<unknown>,
      ): Array<[string, Record<string, string>, string]> => {
        return (call[1] as Array<BulkJob>).map(
          (job: BulkJob): [string, Record<string, string>, string] => {
            return [
              job.jobName,
              job.data,
              job.options?.deduplication?.id || "",
            ];
          },
        );
      },
    );

  return [...oneAtATime, ...together];
}

beforeEach(() => {
  mockAddJob.mockClear();
  mockAddJobs.mockReset();
  mockAddJobs.mockResolvedValue([] as never);

  for (const mock of [
    mockListDiscoveryProjectIds,
    mockListTelemetryScanProjectIds,
    mockListEvaluationProjectIds,
    mockListAutomaticAiProjectIds,
    mockGetOffReasonOfServerWork,
    mockGetOffProductOfServerWorkTable,
    mockDueConnections,
    mockClaimDueStores,
    mockScanTelemetry,
    mockScanStore,
    mockReadConnection,
    mockDiscoverProject,
    mockEvaluateProject,
    mockSuggestForStore,
    mockListProvingProjectIds,
    ...LATER_JOBS_WORK,
  ]) {
    mock.mockReset();
  }

  for (const mock of [
    mockListDiscoveryProjectIds,
    mockListTelemetryScanProjectIds,
    mockListEvaluationProjectIds,
    mockListAutomaticAiProjectIds,
  ]) {
    mock.mockResolvedValue([PROJECT_A, PROJECT_B] as never);
  }

  // Every product on.
  mockGetOffReasonOfServerWork.mockResolvedValue(null as never);
  mockGetOffProductOfServerWorkTable.mockResolvedValue(null as never);
  mockDueConnections.mockResolvedValue([] as never);
  mockClaimDueStores.mockResolvedValue([] as never);
  mockScanTelemetry.mockResolvedValue(undefined as never);
  mockScanStore.mockResolvedValue(undefined as never);
  mockReadConnection.mockResolvedValue(undefined as never);
  mockDiscoverProject.mockResolvedValue(0 as never);
  mockEvaluateProject.mockResolvedValue(undefined as never);
  mockSuggestForStore.mockResolvedValue({ asked: 0, written: 0 } as never);
  mockListProvingProjectIds.mockResolvedValue([] as never);

  for (const mock of LATER_JOBS_WORK) {
    mock.mockResolvedValue(undefined as never);
  }
});

describe("Data Security jobs: wired into the worker at all", () => {
  test("Workers/Index.ts imports the job file as a top-level side effect", () => {
    const file: string = path.join(
      WORKERS_DIR,
      "Jobs",
      "DataSecurity",
      "DataSecurityJobs.ts",
    );
    const indexSource: string = fs.readFileSync(
      path.join(WORKERS_DIR, "Index.ts"),
      { encoding: "utf-8" },
    );

    expect(fs.existsSync(file)).toBe(true);
    expect(indexSource).toMatch(
      new RegExp(
        `^\\s*import\\s+["']${escapeRegExp("./Jobs/DataSecurity/DataSecurityJobs")}["']\\s*;?\\s*$`,
        "m",
      ),
    );
  });

  test("registering logged no error, so nothing was silently swallowed", () => {
    expect(mockedLogger.error).not.toHaveBeenCalled();
  });
});

describe("Data Security jobs: the schedule", () => {
  test("every cron is scheduled exactly once, on its schedule, on the worker queue, with no run on startup", () => {
    expect(registrationAddJobCalls).toHaveLength(CRONS.length);

    for (const cron of CRONS) {
      const calls: Array<Array<unknown>> = registrationAddJobCalls.filter(
        (call: Array<unknown>) => {
          return call[2] === cron.name;
        },
      );

      expect({ cron: cron.name, calls: calls.length }).toEqual({
        cron: cron.name,
        calls: 1,
      });
      expect(calls[0]![0]).toBe("Worker");
      expect(calls[0]![1]).toBe(cron.name);
      expect(calls[0]![3]).toEqual({});
      expect(calls[0]![4]).toEqual({ scheduleAt: cron.schedule });
    }
  });

  test("every cron keeps its own timeout", () => {
    for (const cron of CRONS) {
      expect({
        cron: cron.name,
        timeoutInMs: JobDictionary.getTimeoutInMs(cron.name),
      }).toEqual({ cron: cron.name, timeoutInMs: cron.timeoutInMs });
    }
  });

  test("every queue job is in the job dictionary under a name no cron uses, with its own timeout", () => {
    const cronNames: Set<string> = new Set(
      CRONS.map((cron: CronCase): string => {
        return cron.name;
      }),
    );

    expect(
      new Set(
        QUEUE_JOBS.map((job: { name: string }) => {
          return job.name;
        }),
      ).size,
    ).toBe(QUEUE_JOBS.length);

    for (const job of QUEUE_JOBS) {
      expect({ job: job.name, isACronName: cronNames.has(job.name) }).toEqual({
        job: job.name,
        isACronName: false,
      });
      expect(JobDictionary.has(job.name)).toBe(true);
      expect(typeof JobDictionary.getJobFunction(job.name)).toBe("function");
      expect({
        job: job.name,
        timeoutInMs: JobDictionary.getTimeoutInMs(job.name),
      }).toEqual({ job: job.name, timeoutInMs: job.timeoutInMs });
    }
  });
});

describe("Data Security jobs: what each cron queues", () => {
  async function runCron(name: string): Promise<void> {
    const cron: PromiseVoidFunction = JobDictionary.getJobFunction(name);
    await cron();
  }

  test("Discover queues one discovery per project it has something to do for, and discovers nothing itself", async () => {
    await runCron("DataSecurity:Discover");

    // Its own list (#12346): never every project that only sent telemetry.
    expect(mockListDiscoveryProjectIds).toHaveBeenCalledTimes(1);
    expect(listsRead()).toEqual(["listDiscoveryProjectIds"]);
    expect(mockDiscoverProject).not.toHaveBeenCalled();
    expect(queuedSinceReset()).toEqual([
      [
        DATA_SECURITY_DISCOVER_PROJECT_JOB,
        { projectId: PROJECT_A.toString() },
        `data-security-discover-${PROJECT_A.toString()}`,
      ],
      [
        DATA_SECURITY_DISCOVER_PROJECT_JOB,
        { projectId: PROJECT_B.toString() },
        `data-security-discover-${PROJECT_B.toString()}`,
      ],
    ]);
  });

  test("ScanTelemetry queues one telemetry scan per project that sent telemetry in the hour it reads, and scans nothing itself", async () => {
    await runCron("DataSecurity:ScanTelemetry");

    // Its own list (#12149): the projects with telemetry for it to read.
    expect(mockListTelemetryScanProjectIds).toHaveBeenCalledTimes(1);
    expect(listsRead()).toEqual(["listTelemetryScanProjectIds"]);
    expect(mockScanTelemetry).not.toHaveBeenCalled();
    expect(queuedSinceReset()).toEqual([
      [
        DATA_SECURITY_SCAN_TELEMETRY_JOB,
        { projectId: PROJECT_A.toString() },
        `data-security-telemetry-${PROJECT_A.toString()}`,
      ],
      [
        DATA_SECURITY_SCAN_TELEMETRY_JOB,
        { projectId: PROJECT_B.toString() },
        `data-security-telemetry-${PROJECT_B.toString()}`,
      ],
    ]);
  });

  test("EvaluateAll queues one evaluation per project with a store to evaluate, so accepted risks expire on time", async () => {
    await runCron("DataSecurity:EvaluateAll");

    // Its own list (#12149): the projects with a store, checks on.
    expect(mockListEvaluationProjectIds).toHaveBeenCalledTimes(1);
    expect(listsRead()).toEqual(["listEvaluationProjectIds"]);
    expect(mockEvaluateProject).not.toHaveBeenCalled();
    expect(queuedSinceReset()).toEqual([
      [
        DATA_SECURITY_EVALUATE_PROJECT_JOB,
        { projectId: PROJECT_A.toString() },
        `data-security-evaluate-${PROJECT_A.toString()}`,
      ],
      [
        DATA_SECURITY_EVALUATE_PROJECT_JOB,
        { projectId: PROJECT_B.toString() },
        `data-security-evaluate-${PROJECT_B.toString()}`,
      ],
    ]);
  });

  test("ReadDueConnections queues a read of each connection that is due", async () => {
    mockDueConnections.mockResolvedValue([
      { projectId: PROJECT_A, cloudConnectionId: CONNECTION_ID },
    ] as never);

    await runCron("DataSecurity:ReadDueConnections");

    expect(mockReadConnection).not.toHaveBeenCalled();
    expect(queuedSinceReset()).toEqual([
      [
        DATA_SECURITY_READ_CONNECTION_JOB,
        {
          projectId: PROJECT_A.toString(),
          cloudConnectionId: CONNECTION_ID.toString(),
        },
        `data-security-read-${CONNECTION_ID.toString()}`,
      ],
    ]);
  });

  test("ReadDueConnections queues a read of only the accounts that changed, apart from a read of every account (#12625)", async () => {
    const other: ObjectID = new ObjectID(
      "55555555-5555-4555-8555-555555555555",
    );
    mockDueConnections.mockResolvedValue([
      {
        projectId: PROJECT_A,
        cloudConnectionId: CONNECTION_ID,
        accountIds: ["111111111111", "222222222222"],
      },
      { projectId: PROJECT_B, cloudConnectionId: other },
    ] as never);

    await runCron("DataSecurity:ReadDueConnections");

    expect(mockReadConnection).not.toHaveBeenCalled();
    expect(queuedSinceReset()).toEqual([
      [
        DATA_SECURITY_READ_CONNECTION_JOB,
        {
          projectId: PROJECT_A.toString(),
          cloudConnectionId: CONNECTION_ID.toString(),
          accountIds: "111111111111,222222222222",
        },
        /*
         * Kept apart: a read of a few never keeps a read of every account
         * from being queued, nor a read of other accounts (#12694).
         */
        `data-security-read-accounts-${CONNECTION_ID.toString()}-111111111111-222222222222`,
      ],
      [
        DATA_SECURITY_READ_CONNECTION_JOB,
        {
          projectId: PROJECT_B.toString(),
          cloudConnectionId: other.toString(),
        },
        `data-security-read-${other.toString()}`,
      ],
    ]);
  });

  test("ScanDueStores claims at most 50 stores and queues a scan of each", async () => {
    mockClaimDueStores.mockResolvedValue([
      { projectId: PROJECT_B, dataStoreId: STORE_ID },
    ] as never);

    await runCron("DataSecurity:ScanDueStores");

    expect(mockClaimDueStores).toHaveBeenCalledWith(50);
    expect(mockScanStore).not.toHaveBeenCalled();
    expect(queuedSinceReset()).toEqual([
      [
        DATA_SECURITY_SCAN_STORE_JOB,
        {
          projectId: PROJECT_B.toString(),
          dataStoreId: STORE_ID.toString(),
        },
        `data-security-scan-${STORE_ID.toString()}`,
      ],
    ]);
  });

  test("DecideDataTypes queues a data type discovery for each project with drafts being proven, and decides nothing itself", async () => {
    mockListProvingProjectIds.mockResolvedValue([PROJECT_B] as never);

    await runCron("DataSecurity:DecideDataTypes");

    expect(mockListProvingProjectIds).toHaveBeenCalledTimes(1);
    expect(listsRead()).toEqual(["listProvingProjectIds"]);
    expect(mockDiscoverDataTypes).not.toHaveBeenCalled();
    expect(queuedSinceReset()).toEqual([
      [
        DATA_SECURITY_DISCOVER_DATA_TYPES_JOB,
        { projectId: PROJECT_B.toString() },
        `data-security-data-types-${PROJECT_B.toString()}`,
      ],
    ]);
  });

  test("ProposeStoreOwners queues one owner proposal per project with automatic Data Security AI on, and proposes nothing itself", async () => {
    await runCron("DataSecurity:ProposeStoreOwners");

    // Its own list (#12149): the projects OneUptime AI acts for.
    expect(mockListAutomaticAiProjectIds).toHaveBeenCalledTimes(1);
    expect(listsRead()).toEqual(["listAutomaticAiProjectIds"]);
    expect(mockProposeStoreOwners).not.toHaveBeenCalled();
    expect(queuedSinceReset()).toEqual([
      [
        DATA_SECURITY_PROPOSE_STORE_OWNERS_JOB,
        { projectId: PROJECT_A.toString() },
        `data-security-owners-${PROJECT_A.toString()}`,
      ],
      [
        DATA_SECURITY_PROPOSE_STORE_OWNERS_JOB,
        { projectId: PROJECT_B.toString() },
        `data-security-owners-${PROJECT_B.toString()}`,
      ],
    ]);
  });

  test("DraftRecordsOfProcessing queues one draft of the record of processing of each project with automatic Data Security AI on, and drafts nothing itself", async () => {
    await runCron("DataSecurity:DraftRecordsOfProcessing");

    // Its own list (#12149): the projects OneUptime AI acts for.
    expect(mockListAutomaticAiProjectIds).toHaveBeenCalledTimes(1);
    expect(listsRead()).toEqual(["listAutomaticAiProjectIds"]);
    expect(mockDraftRecords).not.toHaveBeenCalled();
    expect(queuedSinceReset()).toEqual([
      [
        DATA_SECURITY_DRAFT_RECORDS_JOB,
        { projectId: PROJECT_A.toString() },
        `data-security-record-drafts-${PROJECT_A.toString()}`,
      ],
      [
        DATA_SECURITY_DRAFT_RECORDS_JOB,
        { projectId: PROJECT_B.toString() },
        `data-security-record-drafts-${PROJECT_B.toString()}`,
      ],
    ]);
  });

  test("a cron with nothing due queues nothing", async () => {
    for (const mock of Object.values(PROJECT_LISTS)) {
      mock.mockResolvedValue([] as never);
    }

    for (const cron of CRONS) {
      await runCron(cron.name);
    }

    expect(mockAddJob).not.toHaveBeenCalled();
    expect(mockAddJobs).not.toHaveBeenCalled();
  });

  test("each cron queues all it found in one call to the queue, never a job at a time (#12156)", async () => {
    const projects: Array<ObjectID> = Array.from(
      { length: 1000 },
      (): ObjectID => {
        return ObjectID.generate();
      },
    );
    for (const mock of Object.values(PROJECT_LISTS)) {
      mock.mockResolvedValue(projects as never);
    }
    mockDueConnections.mockResolvedValue(
      projects.map((projectId: ObjectID) => {
        return { projectId, cloudConnectionId: ObjectID.generate() };
      }) as never,
    );
    mockClaimDueStores.mockResolvedValue(
      projects.slice(0, 50).map((projectId: ObjectID) => {
        return { projectId, dataStoreId: ObjectID.generate() };
      }) as never,
    );

    for (const cron of CRONS) {
      mockAddJobs.mockClear();

      await runCron(cron.name);

      expect([cron.name, mockAddJobs.mock.calls.length]).toEqual([
        cron.name,
        1,
      ]);

      const jobs: Array<BulkJob> = mockAddJobs.mock
        .calls[0]![1] as Array<BulkJob>;

      expect(mockAddJobs.mock.calls[0]![0]).toBe("Worker");
      expect(jobs).toHaveLength(
        cron.name === "DataSecurity:ScanDueStores" ? 50 : 1000,
      );
      // Each its own job: a fresh id after what it is about.
      expect(
        new Set(
          jobs.map((job: BulkJob): string => {
            return job.jobId;
          }),
        ).size,
      ).toBe(jobs.length);
    }

    expect(mockAddJob).not.toHaveBeenCalled();
  });

  test("a cron whose jobs the queue cannot take logs it and does not fail: its next run asks again", async () => {
    mockAddJobs.mockRejectedValue(new Error("Valkey went away") as never);

    try {
      await expect(runCron("DataSecurity:Discover")).resolves.toBeUndefined();
      expect(mockedLogger.error).toHaveBeenCalledWith(
        "DataSecurity: could not queue the discovery of 2 projects:",
      );
    } finally {
      mockedLogger.error.mockClear();
    }
  });

  test("a cron that cannot list what is due fails, so the failure is seen", async () => {
    const failure: Error = new Error("Postgres went away");

    for (const mock of Object.values(PROJECT_LISTS)) {
      mock.mockRejectedValue(failure as never);
    }

    for (const name of [
      "DataSecurity:Discover",
      "DataSecurity:ScanTelemetry",
      "DataSecurity:EvaluateAll",
      "DataSecurity:DecideDataTypes",
      "DataSecurity:ProposeStoreOwners",
      "DataSecurity:DraftRecordsOfProcessing",
    ]) {
      await expect(runCron(name)).rejects.toThrow(failure);
    }
  });
});

/*
 * The projects each cron is queued for, and the server's switch (#12149).
 * The crons shared one list of every project with anything Data Security
 * might watch, which stopped at 20,000; and they queued work while Data
 * Security was switched off on the server.
 */
describe("Data Security jobs: each cron's own projects, and the server's switch (#12149)", () => {
  const ONLY_DISCOVERED: ObjectID = new ObjectID(
    "55555555-5555-4555-8555-555555555555",
  );
  const WITH_TELEMETRY: ObjectID = new ObjectID(
    "66666666-6666-4666-8666-666666666666",
  );
  const WITH_STORES: ObjectID = new ObjectID(
    "77777777-7777-4777-8777-777777777777",
  );
  const WITH_AUTOMATIC_AI: ObjectID = new ObjectID(
    "88888888-8888-4888-8888-888888888888",
  );
  const PROVING: ObjectID = new ObjectID(
    "99999999-9999-4999-8999-999999999999",
  );

  async function runCron(name: string): Promise<void> {
    await JobDictionary.getJobFunction(name)();
  }

  // The job names and projects queued since the last reset, in order.
  function queuedProjects(): Array<[string, string]> {
    return queuedSinceReset().map(
      ([jobName, data]: [string, Record<string, string>, string]): [
        string,
        string,
      ] => {
        return [jobName, data["projectId"] || ""];
      },
    );
  }

  function arrangeDueWork(): void {
    mockListDiscoveryProjectIds.mockResolvedValue([ONLY_DISCOVERED] as never);
    mockListTelemetryScanProjectIds.mockResolvedValue([
      WITH_TELEMETRY,
    ] as never);
    mockListEvaluationProjectIds.mockResolvedValue([WITH_STORES] as never);
    mockListAutomaticAiProjectIds.mockResolvedValue([
      WITH_AUTOMATIC_AI,
    ] as never);
    mockListProvingProjectIds.mockResolvedValue([PROVING] as never);
    mockDueConnections.mockResolvedValue([
      { projectId: PROJECT_A, cloudConnectionId: CONNECTION_ID },
    ] as never);
    mockClaimDueStores.mockResolvedValue([
      { projectId: PROJECT_B, dataStoreId: STORE_ID },
    ] as never);
  }

  async function runEveryCron(): Promise<void> {
    for (const cron of CRONS) {
      await runCron(cron.name);
    }
  }

  test("each cron queues the projects of its own list, never another's", async () => {
    arrangeDueWork();

    await runEveryCron();

    expect(queuedProjects()).toEqual([
      [DATA_SECURITY_DISCOVER_PROJECT_JOB, ONLY_DISCOVERED.toString()],
      [DATA_SECURITY_READ_CONNECTION_JOB, PROJECT_A.toString()],
      [DATA_SECURITY_SCAN_STORE_JOB, PROJECT_B.toString()],
      [DATA_SECURITY_SCAN_TELEMETRY_JOB, WITH_TELEMETRY.toString()],
      [DATA_SECURITY_EVALUATE_PROJECT_JOB, WITH_STORES.toString()],
      [DATA_SECURITY_DISCOVER_DATA_TYPES_JOB, PROVING.toString()],
      [DATA_SECURITY_PROPOSE_STORE_OWNERS_JOB, WITH_AUTOMATIC_AI.toString()],
      [DATA_SECURITY_DRAFT_RECORDS_JOB, WITH_AUTOMATIC_AI.toString()],
    ]);

    // Each list read once a run, by the cron it is for.
    expect(mockListDiscoveryProjectIds).toHaveBeenCalledTimes(1);
    expect(mockListTelemetryScanProjectIds).toHaveBeenCalledTimes(1);
    expect(mockListEvaluationProjectIds).toHaveBeenCalledTimes(1);
    expect(mockListAutomaticAiProjectIds).toHaveBeenCalledTimes(2);
    expect(mockListProvingProjectIds).toHaveBeenCalledTimes(1);
  });

  test("while Data Security is switched off, its own crons read and queue nothing; discovery and the cloud reads go on for Data Observability", async () => {
    arrangeDueWork();
    mockGetOffReasonOfServerWork.mockImplementation((async (
      product: ProductKey,
    ) => {
      return product === ProductKey.DataSecurity
        ? ServerProductOffReason.SwitchedOff
        : null;
    }) as never);

    await runEveryCron();

    expect(mockGetOffReasonOfServerWork).toHaveBeenCalledWith(
      ProductKey.DataSecurity,
    );
    expect(queuedProjects()).toEqual([
      [DATA_SECURITY_DISCOVER_PROJECT_JOB, ONLY_DISCOVERED.toString()],
      [DATA_SECURITY_READ_CONNECTION_JOB, PROJECT_A.toString()],
    ]);
    // No store is claimed, so none is held from its next scan.
    expect(mockClaimDueStores).not.toHaveBeenCalled();
    expect(listsRead()).toEqual(["listDiscoveryProjectIds"]);

    // Switched on again: the next runs queue as before.
    mockGetOffReasonOfServerWork.mockResolvedValue(null as never);
    mockAddJobs.mockClear();

    await runEveryCron();

    expect(queuedProjects()).toHaveLength(8);
  });

  test("while every product a data store serves is switched off, no cron reads or queues anything", async () => {
    arrangeDueWork();
    mockGetOffReasonOfServerWork.mockResolvedValue(
      ServerProductOffReason.SwitchedOff as never,
    );
    mockGetOffProductOfServerWorkTable.mockResolvedValue({
      product: ProductKey.DataSecurity,
      reason: ServerProductOffReason.SwitchedOff,
    } as never);

    await runEveryCron();

    expect(mockGetOffProductOfServerWorkTable).toHaveBeenCalledWith(
      "DataStore",
    );
    expect(mockAddJob).not.toHaveBeenCalled();
    expect(mockAddJobs).not.toHaveBeenCalled();
    expect(listsRead()).toEqual([]);
    expect(mockDueConnections).not.toHaveBeenCalled();
    expect(mockClaimDueStores).not.toHaveBeenCalled();
  });
});

describe("Data Security jobs: what each queue job runs", () => {
  test("DiscoverProject discovers the project its payload names", async () => {
    await JobDictionary.getJobFunction(DATA_SECURITY_DISCOVER_PROJECT_JOB)(
      jobOf({ projectId: PROJECT_A.toString() }),
    );

    expect(mockDiscoverProject).toHaveBeenCalledTimes(1);
    expect(String(mockDiscoverProject.mock.calls[0]![0])).toBe(
      PROJECT_A.toString(),
    );
  });

  test("ScanTelemetry scans the telemetry of the project its payload names", async () => {
    await JobDictionary.getJobFunction(DATA_SECURITY_SCAN_TELEMETRY_JOB)(
      jobOf({ projectId: PROJECT_B.toString() }),
    );

    expect(mockScanTelemetry).toHaveBeenCalledTimes(1);
    expect(String(mockScanTelemetry.mock.calls[0]![0])).toBe(
      PROJECT_B.toString(),
    );
  });

  test("EvaluateProject evaluates the project its payload names", async () => {
    await JobDictionary.getJobFunction(DATA_SECURITY_EVALUATE_PROJECT_JOB)(
      jobOf({ projectId: PROJECT_A.toString() }),
    );

    expect(mockEvaluateProject).toHaveBeenCalledTimes(1);
    expect(String(mockEvaluateProject.mock.calls[0]![0])).toBe(
      PROJECT_A.toString(),
    );
  });

  test("ScanStore scans the store its payload names, in its project", async () => {
    await JobDictionary.getJobFunction(DATA_SECURITY_SCAN_STORE_JOB)(
      jobOf({
        projectId: PROJECT_A.toString(),
        dataStoreId: STORE_ID.toString(),
      }),
    );

    expect(mockScanStore).toHaveBeenCalledTimes(1);
    expect(mockScanStore.mock.calls[0]!.map(String)).toEqual([
      PROJECT_A.toString(),
      STORE_ID.toString(),
    ]);
  });

  test("ReadConnection reads the connection its payload names, in its project", async () => {
    await JobDictionary.getJobFunction(DATA_SECURITY_READ_CONNECTION_JOB)(
      jobOf({
        projectId: PROJECT_B.toString(),
        cloudConnectionId: CONNECTION_ID.toString(),
      }),
    );

    expect(mockReadConnection).toHaveBeenCalledTimes(1);
    expect(mockReadConnection.mock.calls[0]!.map(String)).toEqual([
      PROJECT_B.toString(),
      CONNECTION_ID.toString(),
    ]);
  });

  test("ReadConnection reads only the accounts its payload names, when it names any (#12625)", async () => {
    await JobDictionary.getJobFunction(DATA_SECURITY_READ_CONNECTION_JOB)(
      jobOf({
        projectId: PROJECT_B.toString(),
        cloudConnectionId: CONNECTION_ID.toString(),
        accountIds: " 111111111111,,222222222222 ",
      }),
    );
    await JobDictionary.getJobFunction(DATA_SECURITY_READ_CONNECTION_JOB)(
      jobOf({
        projectId: PROJECT_B.toString(),
        cloudConnectionId: CONNECTION_ID.toString(),
        accountIds: " , ",
      }),
    );

    expect(
      mockReadConnection.mock.calls.map((call: Array<unknown>): unknown => {
        return [String(call[0]), String(call[1]), call[2]];
      }),
    ).toEqual([
      [
        PROJECT_B.toString(),
        CONNECTION_ID.toString(),
        { accountIds: ["111111111111", "222222222222"] },
      ],
      // None named: every account.
      [PROJECT_B.toString(), CONNECTION_ID.toString(), undefined],
    ]);
  });

  test("SuggestFieldTypes asks about the fields of the store its payload names, in its project", async () => {
    await JobDictionary.getJobFunction(DATA_SECURITY_SUGGEST_FIELD_TYPES_JOB)(
      jobOf({
        projectId: PROJECT_B.toString(),
        dataStoreId: STORE_ID.toString(),
      }),
    );

    expect(mockSuggestForStore).toHaveBeenCalledTimes(1);

    const asked: { projectId: ObjectID; dataStoreId: ObjectID } =
      mockSuggestForStore.mock.calls[0]![0] as {
        projectId: ObjectID;
        dataStoreId: ObjectID;
      };

    expect([asked.projectId.toString(), asked.dataStoreId.toString()]).toEqual([
      PROJECT_B.toString(),
      STORE_ID.toString(),
    ]);
    // Asked by a scan, never by a schedule.
    expect(
      registrationAddJobCalls.map((call: Array<unknown>) => {
        return call[2];
      }),
    ).not.toContain(DATA_SECURITY_SUGGEST_FIELD_TYPES_JOB);
  });

  test("DiscoverDataTypes finds and decides the data types of the project its payload names", async () => {
    await JobDictionary.getJobFunction(DATA_SECURITY_DISCOVER_DATA_TYPES_JOB)(
      jobOf({ projectId: PROJECT_A.toString() }),
    );

    expect(mockDiscoverDataTypes).toHaveBeenCalledTimes(1);
    expect(
      String(
        (mockDiscoverDataTypes.mock.calls[0]![0] as { projectId: ObjectID })
          .projectId,
      ),
    ).toBe(PROJECT_A.toString());
  });

  test("ProposeStoreOwners proposes owners for the stores of the project its payload names, or of the cloud connection it names", async () => {
    await JobDictionary.getJobFunction(DATA_SECURITY_PROPOSE_STORE_OWNERS_JOB)(
      jobOf({ projectId: PROJECT_A.toString() }),
    );
    await JobDictionary.getJobFunction(DATA_SECURITY_PROPOSE_STORE_OWNERS_JOB)(
      jobOf({
        projectId: PROJECT_B.toString(),
        cloudConnectionId: CONNECTION_ID.toString(),
      }),
    );

    expect(
      mockProposeStoreOwners.mock.calls.map(
        (call: Array<unknown>): Array<string | undefined> => {
          const asked: {
            projectId: ObjectID;
            cloudConnectionId?: ObjectID | undefined;
          } = call[0] as {
            projectId: ObjectID;
            cloudConnectionId?: ObjectID | undefined;
          };

          return [
            asked.projectId.toString(),
            asked.cloudConnectionId?.toString(),
          ];
        },
      ),
    ).toEqual([
      [PROJECT_A.toString(), undefined],
      [PROJECT_B.toString(), CONNECTION_ID.toString()],
    ]);
  });

  test("DraftRecords drafts the record of processing of the project its payload names", async () => {
    await JobDictionary.getJobFunction(DATA_SECURITY_DRAFT_RECORDS_JOB)(
      jobOf({ projectId: PROJECT_B.toString() }),
    );

    expect(mockDraftRecords).toHaveBeenCalledTimes(1);
    expect(
      String(
        (mockDraftRecords.mock.calls[0]![0] as { projectId: ObjectID })
          .projectId,
      ),
    ).toBe(PROJECT_B.toString());
  });

  test("a payload without the valid ids a job needs runs nothing; a project job needs only the project's", async () => {
    const payloads: Array<QueueJob | undefined> = [
      undefined,
      jobOf({}),
      jobOf({ projectId: "not-an-id" }),
      jobOf({ projectId: PROJECT_A.toString(), dataStoreId: "../x" }),
      jobOf({ projectId: PROJECT_A.toString(), cloudConnectionId: "" }),
    ];

    for (const job of QUEUE_JOBS) {
      for (const payload of payloads) {
        await expect(
          JobDictionary.getJobFunction(job.name)(payload),
        ).resolves.toBeUndefined();
      }
    }

    expect(mockDiscoverProject).toHaveBeenCalledTimes(2);
    expect(mockScanTelemetry).toHaveBeenCalledTimes(2);
    expect(mockEvaluateProject).toHaveBeenCalledTimes(2);
    expect(mockScanStore).not.toHaveBeenCalled();
    expect(mockReadConnection).not.toHaveBeenCalled();
    expect(mockSuggestForStore).not.toHaveBeenCalled();

    // The later jobs: a project's ran for the two payloads with a valid project.
    expect({
      discoverDataTypes: mockDiscoverDataTypes.mock.calls.length,
      tuneScans: mockTuneScans.mock.calls.length,
      proposeStoreOwners: mockProposeStoreOwners.mock.calls.length,
      draftRecords: mockDraftRecords.mock.calls.length,
      proposeOwnerRules: mockProposeOwnerRules.mock.calls.length,
      groupIssues: mockGroupIssues.mock.calls.length,
      proposeTelemetryFixes: mockProposeTelemetryFixes.mock.calls.length,
      // A store's, an issue's, a held email's and a case's need their own ids too.
      judgeFindings: mockJudgeStore.mock.calls.length,
      aiEvaluateIssue: mockAiEvaluateIssue.mock.calls.length,
      notifyOwners: mockSendOwnerNotice.mock.calls.length,
      assessExposure: mockAssessExposure.mock.calls.length,
    }).toEqual({
      discoverDataTypes: 2,
      tuneScans: 2,
      proposeStoreOwners: 2,
      draftRecords: 2,
      proposeOwnerRules: 2,
      groupIssues: 2,
      proposeTelemetryFixes: 2,
      judgeFindings: 0,
      aiEvaluateIssue: 0,
      notifyOwners: 0,
      assessExposure: 0,
    });
  });

  test("a job whose work fails fails, so the queue sees it", async () => {
    const failure: Error = new Error("The read failed.");
    mockEvaluateProject.mockRejectedValue(failure as never);

    await expect(
      JobDictionary.getJobFunction(DATA_SECURITY_EVALUATE_PROJECT_JOB)(
        jobOf({ projectId: PROJECT_A.toString() }),
      ),
    ).rejects.toThrow(failure);
  });
});
