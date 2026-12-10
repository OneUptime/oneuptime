/**
 * @jest-environment-options {"customExportConditions": ["node", "require", "default"]}
 */
import type * as BullMQ from "bullmq";
import AlertEpisode from "../../../../Models/DatabaseModels/AlertEpisode";
import Incident from "../../../../Models/DatabaseModels/Incident";
import IncidentEpisode from "../../../../Models/DatabaseModels/IncidentEpisode";
import Queue, { QueueJob } from "../../../../Server/Infrastructure/Queue";
import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import AlertEpisodeLabelRuleEngineService from "../../../../Server/Services/AlertEpisodeLabelRuleEngineService";
import AlertEpisodeOnCallRuleEngineService from "../../../../Server/Services/AlertEpisodeOnCallRuleEngineService";
import AlertEpisodeOwnerRuleEngineService from "../../../../Server/Services/AlertEpisodeOwnerRuleEngineService";
import AlertEpisodePrivacyRuleEngineService from "../../../../Server/Services/AlertEpisodePrivacyRuleEngineService";
import AlertEpisodeService from "../../../../Server/Services/AlertEpisodeService";
import AlertEpisodeStateTimelineService from "../../../../Server/Services/AlertEpisodeStateTimelineService";
import AutoRemediationRuleEngineService from "../../../../Server/Services/AutoRemediationRuleEngineService";
import IncidentEpisodeLabelRuleEngineService from "../../../../Server/Services/IncidentEpisodeLabelRuleEngineService";
import IncidentEpisodeOnCallRuleEngineService from "../../../../Server/Services/IncidentEpisodeOnCallRuleEngineService";
import IncidentEpisodeOwnerRuleEngineService from "../../../../Server/Services/IncidentEpisodeOwnerRuleEngineService";
import IncidentEpisodePrivacyRuleEngineService from "../../../../Server/Services/IncidentEpisodePrivacyRuleEngineService";
import IncidentEpisodeService from "../../../../Server/Services/IncidentEpisodeService";
import IncidentEpisodeStateTimelineService from "../../../../Server/Services/IncidentEpisodeStateTimelineService";
import IncidentGroupingEngineService from "../../../../Server/Services/IncidentGroupingEngineService";
import IncidentLabelRuleEngineService from "../../../../Server/Services/IncidentLabelRuleEngineService";
import IncidentOnCallRuleEngineService from "../../../../Server/Services/IncidentOnCallRuleEngineService";
import IncidentOwnerRuleEngineService from "../../../../Server/Services/IncidentOwnerRuleEngineService";
import IncidentPrivacyRuleEngineService from "../../../../Server/Services/IncidentPrivacyRuleEngineService";
import IncidentService from "../../../../Server/Services/IncidentService";
import IncidentSlaService from "../../../../Server/Services/IncidentSlaService";
import IncidentStateTimelineService from "../../../../Server/Services/IncidentStateTimelineService";
import RunbookExecutionService from "../../../../Server/Services/RunbookExecutionService";
import RunbookRuleEngineService from "../../../../Server/Services/RunbookRuleEngineService";
import { OnCreate } from "../../../../Server/Types/Database/Hooks";
import AiFirstResponder from "../../../../Server/Utils/AI/FirstResponder/AiFirstResponder";
import AIIncidentInvestigationRunner from "../../../../Server/Utils/AI/SRE/IncidentInvestigationRunner";
import RecordCreatedFollowUp, {
  CreatedRecordType,
  HandOverResult,
  RecordCreatedFollowUpHandle,
  RecordCreatedFollowUpStage,
} from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUp";
import RecordCreatedFollowUpRun from "../../../../Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUpRun";
import OwnerRuleAssignment from "../../../../Server/Utils/Rules/OwnerRuleAssignment";
import VideoCallRuleExecutor from "../../../../Server/Utils/VideoCall/VideoCallRuleExecutor";
import ChannelMembersNotAddedNotice from "../../../../Server/Utils/Workspace/LiveMessages/ChannelMembersNotAddedNotice";
import WorkspaceCreatedMessageFirst from "../../../../Server/Utils/Workspace/WorkspaceCreatedMessageFirst";
import CreatedFollowUpSteps from "../../../../Server/Utils/RecordCreatedFollowUp/CreatedFollowUpSteps";
import OnCallRulesPagingOfCreate, {
  ON_CALL_RULES_PAGING_VALUE,
} from "../../../../Server/Utils/RecordCreatedFollowUp/OnCallRulesPagingOfCreate";
import { OnCallRulesPaging } from "../../../../Server/Utils/OnCall/OnCallRulePageAs";
import { OnCallRulePagingHold } from "../../../../Server/Utils/OnCall/OnCallRulePagingHold";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import { StartingStage } from "../../../../Utils/StartingStage";
import {
  TestRedisClient,
  connectTestRedis,
} from "../../TestingUtils/Redis/TestRedisClient";
import getTestRedisConnectionOptions from "../../TestingUtils/Redis/TestRedisOptions";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../Server/Utils/Logger");

/*
 * A NEW INCIDENT'S FOLLOW-UP JOB ON A REAL BULLMQ QUEUE (#12323) - AND A NEW
 * EPISODE'S (#12531).
 *
 * RecordCreatedFollowUp.test.ts checks what the server that made a record
 * asks of its job; only BullMQ and Valkey answer what then happens to it:
 * that a lease kept up holds the job back, that a lease that runs out -
 * the server stopped - lets a worker take every step over, that the
 * hand-over runs it at once, in its project's place in the line, and that
 * a worker runs no more of them at once than its concurrency.
 *
 * The jobs go through RecordCreatedFollowUp's own adding (Queue.addJob) onto
 * a BullMQ queue of this suite's own; its workers run them as the Workers
 * feature set does (RecordCreatedFollowUpRun). The lease is cut to a second
 * so the suite does not wait 45.
 *
 * The jest config maps "bullmq" to a stand-in (Tests/__mocks__/bullmq.js),
 * so this suite loads the real one from its CommonJS build (see
 * AIInvestigationQueueFairShareValkey.test.ts).
 *
 * It needs Valkey: CI's test-setup.sh starts one on localhost:6310, which
 * TestRedisOptions points at. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16323:6379 valkey/valkey:9.1-alpine
 *   RECORD_CREATED_FOLLOW_UP_TEST_REDIS_URL=redis://localhost:16323 \
 *     npx jest Tests/Server/Utils/RecordCreatedFollowUp/RecordCreatedFollowUpValkey.test.ts
 */

const redisUrl: string | undefined =
  process.env["RECORD_CREATED_FOLLOW_UP_TEST_REDIS_URL"];

function connection(): BullMQ.ConnectionOptions {
  if (redisUrl) {
    const url: URL = new URL(redisUrl);

    return {
      host: url.hostname,
      port: Number(url.port || 6379),
      ...(url.username ? { username: decodeURIComponent(url.username) } : {}),
      ...(url.password ? { password: decodeURIComponent(url.password) } : {}),
      maxRetriesPerRequest: null,
    };
  }

  return {
    ...getTestRedisConnectionOptions(),
    lazyConnect: false,
    maxRetriesPerRequest: null,
  };
}

const LEASE_MS: number = 1000;
const HEARTBEAT_MS: number = 200;

const saved: {
  leaseMs: number;
  heartbeatMs: number;
} = {
  leaseMs: RecordCreatedFollowUp.LEASE_MS,
  heartbeatMs: RecordCreatedFollowUp.HEARTBEAT_MS,
};

let bullmq: typeof BullMQ;
let queue: BullMQ.Queue;
let client: TestRedisClient;
let workers: Array<BullMQ.Worker> = [];
const projects: Array<ObjectID> = [];

// Whether the Valkey answered and the queue is up: what the teardown has to undo.
let isReady: boolean = false;

interface Ran {
  recordId: string;
  projectId: string;
  stage: string;
}

// A worker of this suite's queue, running each job as the Workers feature set does.
function startWorker(
  concurrency: number,
  run: (job: QueueJob) => Promise<void> = (job: QueueJob): Promise<void> => {
    return RecordCreatedFollowUpRun.run(job);
  },
): BullMQ.Worker {
  const worker: BullMQ.Worker = new bullmq.Worker(
    queue.name,
    async (job: BullMQ.Job): Promise<void> => {
      await run(job as unknown as QueueJob);
    },
    { connection: connection(), concurrency: concurrency },
  );
  workers.push(worker);
  return worker;
}

async function waitUntil(
  isDone: () => boolean,
  timeoutMs: number,
): Promise<void> {
  const until: number = Date.now() + timeoutMs;

  while (!isDone() && Date.now() < until) {
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 25);
    });
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

function project(): ObjectID {
  const projectId: ObjectID = ObjectID.generate();
  projects.push(projectId);
  return projectId;
}

// A new incident's create queues its job, as IncidentService.onCreateSuccess does.
function created(data: { projectId: ObjectID; incidentId?: ObjectID }): {
  handle: RecordCreatedFollowUpHandle;
  incidentId: ObjectID;
} {
  const incidentId: ObjectID = data.incidentId || ObjectID.generate();

  return {
    incidentId,
    handle: RecordCreatedFollowUp.begin({
      recordType: CreatedRecordType.Incident,
      recordId: incidentId,
      projectId: data.projectId,
      context: {
        startingStage: StartingStage.Open,
        isCreatedAsRoot: true,
        createdStateName: "Investigating",
        createdSeverityName: "Critical",
      },
    }),
  };
}

// The job a worker runs, stood in: which record, at which stage.
function recordingRuns(ran: Array<Ran>): void {
  jest
    .spyOn(IncidentService, "runCreatedFollowUpJob")
    .mockImplementation(
      async (data: {
        incidentId: ObjectID;
        isTakeOver: boolean;
      }): Promise<void> => {
        ran.push({
          recordId: data.incidentId.toString(),
          projectId: "",
          stage: data.isTakeOver
            ? RecordCreatedFollowUpStage.FirstSteps
            : RecordCreatedFollowUpStage.Rest,
        });
      },
    );
}

beforeAll(async () => {
  /*
   * First, as it gives up at once: without a Valkey the suite fails now,
   * rather than BullMQ retrying until each hook times out.
   */
  client = await connectTestRedis(redisUrl);

  const realBullMq: string = "bullmq/dist/cjs/index.js";
  bullmq = (await import(realBullMq)) as typeof BullMQ;

  queue = new bullmq.Queue(
    `record-created-follow-up-${ObjectID.generate().toString()}`,
    { connection: connection(), skipVersionCheck: true },
  );
  await queue.waitUntilReady();
  isReady = true;
});

beforeEach(() => {
  RecordCreatedFollowUp.LEASE_MS = LEASE_MS;
  RecordCreatedFollowUp.HEARTBEAT_MS = HEARTBEAT_MS;

  // The jobs go onto this suite's own queue, through Queue.addJob.
  jest.spyOn(Queue, "getQueue").mockReturnValue(queue as never);
  jest.spyOn(Redis, "getClient").mockReturnValue(client as ClientType);
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
});

afterEach(async () => {
  for (const worker of workers) {
    await worker.close();
  }
  workers = [];

  jest.restoreAllMocks();
  RecordCreatedFollowUp.LEASE_MS = saved.leaseMs;
  RecordCreatedFollowUp.HEARTBEAT_MS = saved.heartbeatMs;

  if (!isReady) {
    return;
  }

  await queue.obliterate({ force: true });

  for (const projectId of projects.splice(0)) {
    await client.del(
      `record-created-follow-up:project-count:${projectId.toString()}`,
    );
  }
});

afterAll(async () => {
  if (isReady) {
    await queue.close();
  }

  if (client) {
    await client.quit();
  }
});

describe("a new incident's follow-up job on BullMQ", () => {
  test("held back while the server that made the incident keeps its lease - well past the lease - then run at once, for the rest, when handed over", async () => {
    const ran: Array<Ran> = [];
    recordingRuns(ran);
    startWorker(2);

    const { handle, incidentId } = created({ projectId: project() });
    expect(await handle.isQueued()).toBe(true);

    // Its first steps take three leases: the job waits them out.
    await sleep(LEASE_MS * 3);
    expect(ran).toEqual([]);
    expect(
      await queue.getJobState(
        RecordCreatedFollowUp.getJobId(CreatedRecordType.Incident, incidentId),
      ),
    ).toBe("delayed");

    const handedOverAt: number = Date.now();
    expect(await handle.handOver()).toBe(HandOverResult.Job);
    await waitUntil(() => {
      return ran.length > 0;
    }, 5000);

    expect(ran).toEqual([
      {
        recordId: incidentId.toString(),
        projectId: "",
        stage: RecordCreatedFollowUpStage.Rest,
      },
    ]);
    // At once, not at the end of a lease.
    expect(Date.now() - handedOverAt).toBeLessThan(LEASE_MS);
  });

  /*
   * #13595: a first step that failed where the incident was made - its
   * pages, whose feed entry could not be written - is left to its job with
   * the rest. Only BullMQ says the job's data keeps it, for every run.
   */
  test("REGRESSION: a first step that failed where the incident was made, left to its job, reaches each run of it - a run that fails is run again with it", async () => {
    const backoffMs: number = RecordCreatedFollowUp.JOB_BACKOFF_MS;
    RecordCreatedFollowUp.JOB_BACKOFF_MS = 100;

    try {
      const runs: Array<{ isTakeOver: boolean; left: JSONObject | null }> = [];
      jest
        .spyOn(IncidentService, "runCreatedFollowUpJob")
        .mockImplementation(
          async (data: {
            isTakeOver: boolean;
            steps: CreatedFollowUpSteps;
          }): Promise<void> => {
            runs.push({
              isTakeOver: data.isTakeOver,
              left: data.steps.getLeft("paging"),
            });

            if (runs.length === 1) {
              throw new Error("The database is gone");
            }
          },
        );
      startWorker(1);

      const { handle } = created({ projectId: project() });
      expect(await handle.isQueued()).toBe(true);

      handle.leaveToJob("paging", { observerPolicyIds: ["a policy"] });
      expect(await handle.handOver()).toBe(HandOverResult.Job);

      await waitUntil(() => {
        return runs.length >= 2;
      }, 10000);

      expect(runs).toEqual([
        { isTakeOver: false, left: { observerPolicyIds: ["a policy"] } },
        { isTakeOver: false, left: { observerPolicyIds: ["a policy"] } },
      ]);
    } finally {
      RecordCreatedFollowUp.JOB_BACKOFF_MS = backoffMs;
    }
  });

  /*
   * #13626: what the incident's on-call rules paged, told to its job as soon
   * as they ran, reaches the job that takes its create over once its server
   * stopped - through BullMQ's progress, a hold's moment with it. How a
   * take-over of each kind of record pages with it is
   * TakeOverPagesAsItsRulesPaged's.
   */
  test("what its on-call rules paged, told to its job where it was made, reaches the job that takes it over, through the job's progress", async () => {
    const paging: OnCallRulesPaging = {
      addedPolicyIds: ["a held policy"],
      observerPolicyIds: ["an observers' policy"],
      holds: new Map<string, OnCallRulePagingHold>([
        [
          "a held policy",
          {
            pagingStartsAt: new Date("2026-12-11T09:00:00.000Z"),
            waitingStatusMessage: "Waiting for working hours.",
          },
        ],
      ]),
    };
    const runs: Array<{ isTakeOver: boolean; paging: OnCallRulesPaging }> = [];

    jest
      .spyOn(IncidentService, "runCreatedFollowUpJob")
      .mockImplementation(
        async (data: {
          isTakeOver: boolean;
          steps: CreatedFollowUpSteps;
        }): Promise<void> => {
          runs.push({
            isTakeOver: data.isTakeOver,
            paging: await OnCallRulesPagingOfCreate.getForTakeOver({
              steps: data.steps,
              record: {},
              workOut: async (): Promise<OnCallRulesPaging> => {
                throw new Error("The rules are worked out again");
              },
            }),
          });
        },
      );
    startWorker(1);

    const { handle, incidentId } = created({ projectId: project() });
    expect(await handle.isQueued()).toBe(true);

    OnCallRulesPagingOfCreate.tellJob({ followUp: handle, paging: paging });

    const jobId: string = RecordCreatedFollowUp.getJobId(
      CreatedRecordType.Incident,
      incidentId,
    );
    let told: boolean = false;
    for (let read: number = 0; read < 200 && !told; read++) {
      const queued: BullMQ.Job | undefined = await queue.getJob(jobId);
      told = Boolean(
        (queued?.progress as { values?: JSONObject } | undefined)?.values?.[
          ON_CALL_RULES_PAGING_VALUE
        ],
      );
      if (!told) {
        await sleep(25);
      }
    }
    expect(told).toBe(true);

    // The server stops: its lease is no longer kept, and nothing is handed over.
    (handle as unknown as { stopHeartbeat: () => void }).stopHeartbeat();

    await waitUntil(() => {
      return runs.length > 0;
    }, LEASE_MS + 5000);

    expect(runs).toEqual([{ isTakeOver: true, paging: paging }]);
  });

  test("REGRESSION (AC1): the server stops right after the incident's create - its job takes every step over once the lease runs out: its owner rules, pages, grouping and SLA", async () => {
    const steps: Array<string> = [];
    const log: (name: string) => () => Promise<undefined> = (
      name: string,
    ): (() => Promise<undefined>) => {
      return async (): Promise<undefined> => {
        steps.push(name);
        return undefined;
      };
    };

    const projectId: ObjectID = project();
    const incidentId: ObjectID = ObjectID.generate();
    const incident: Incident = new Incident();
    incident.id = incidentId;
    incident.projectId = projectId;
    incident.createdAt = new Date();
    incident.declaredAt = incident.createdAt;
    incident.changeMonitorStatusToId = ObjectID.generate();

    // What the job reads and runs, stood in at the services it calls.
    jest
      .spyOn(
        IncidentService as unknown as {
          readCreatedIncidentForFollowUp: () => Promise<Incident>;
        },
        "readCreatedIncidentForFollowUp",
      )
      .mockResolvedValue(incident);
    jest.spyOn(IncidentService, "findOneById").mockResolvedValue(incident);
    jest.spyOn(IncidentService, "isIncidentResolved").mockResolvedValue(false);
    jest
      .spyOn(IncidentStateTimelineService, "countBy")
      .mockResolvedValue(new PositiveNumber(1));
    jest
      .spyOn(RunbookExecutionService, "countBy")
      .mockResolvedValue(new PositiveNumber(0));
    jest
      .spyOn(IncidentPrivacyRuleEngineService, "applyRulesToIncident")
      .mockImplementation(log("privacy") as never);
    jest
      .spyOn(IncidentOwnerRuleEngineService, "applyRulesToIncident")
      .mockImplementation(log("owner rules") as never);
    jest
      .spyOn(
        IncidentService as unknown as {
          releaseCreatedNotificationHeldForOwners: () => Promise<void>;
        },
        "releaseCreatedNotificationHeldForOwners",
      )
      .mockImplementation(log("owners told") as never);
    jest
      .spyOn(IncidentLabelRuleEngineService, "applyRulesToIncident")
      .mockImplementation(log("label rules") as never);
    jest
      .spyOn(RunbookRuleEngineService, "applyRulesToIncident")
      .mockImplementation(log("runbooks") as never);
    jest
      .spyOn(IncidentOnCallRuleEngineService, "applyRulesToIncident")
      .mockImplementation(log("on-call rules") as never);
    jest
      .spyOn(AiFirstResponder, "onRecordCreated")
      .mockImplementation(log("first responder") as never);
    jest
      .spyOn(
        IncidentService as unknown as {
          executeOnCallDutyPoliciesAsync: () => Promise<void>;
        },
        "executeOnCallDutyPoliciesAsync",
      )
      .mockImplementation(log("paging") as never);
    jest
      .spyOn(IncidentGroupingEngineService, "processIncident")
      .mockImplementation(log("grouping") as never);
    jest
      .spyOn(
        IncidentService as unknown as {
          handleIncidentWorkspaceOperationsAsync: () => Promise<Array<never>>;
        },
        "handleIncidentWorkspaceOperationsAsync",
      )
      .mockImplementation((async (): Promise<Array<never>> => {
        steps.push("channels");
        return [];
      }) as never);
    jest
      .spyOn(
        IncidentService as unknown as {
          createIncidentFeedAsync: () => Promise<void>;
        },
        "createIncidentFeedAsync",
      )
      .mockImplementation(log("Incident Created") as never);
    jest
      .spyOn(ChannelMembersNotAddedNotice, "noteAll")
      .mockImplementation(log("note") as never);
    jest
      .spyOn(WorkspaceCreatedMessageFirst, "postHeld")
      .mockImplementation(log("held messages") as never);
    jest
      .spyOn(VideoCallRuleExecutor, "startCallsForIncident")
      .mockImplementation(log("video calls") as never);
    jest
      .spyOn(IncidentSlaService, "createSlaForIncident")
      .mockImplementation(log("sla") as never);
    jest
      .spyOn(IncidentService, "refreshReminderSchedule")
      .mockImplementation(log("reminders") as never);
    jest
      .spyOn(AIIncidentInvestigationRunner, "investigateNewIncident")
      .mockImplementation((async (): Promise<boolean> => {
        steps.push("ai");
        return false;
      }) as never);
    jest
      .spyOn(AutoRemediationRuleEngineService, "onIncidentCreated")
      .mockImplementation(log("remediation") as never);
    jest
      .spyOn(
        IncidentService as unknown as {
          handleMonitorStatusChangeAsync: () => Promise<void>;
        },
        "handleMonitorStatusChangeAsync",
      )
      .mockImplementation(log("monitor status") as never);
    jest
      .spyOn(IncidentService, "disableActiveMonitoringIfManualIncident")
      .mockImplementation(log("pause monitoring") as never);

    startWorker(2);

    const { handle } = created({
      projectId: projectId,
      incidentId: incidentId,
    });
    expect(await handle.isQueued()).toBe(true);

    // The server stops: its lease is no longer kept, and nothing is handed over.
    (handle as unknown as { stopHeartbeat: () => void }).stopHeartbeat();
    const stoppedAt: number = Date.now();

    await waitUntil(() => {
      return steps.includes("remediation");
    }, LEASE_MS + 5000);

    // Not before the lease ran out: the server might still have handed it over.
    expect(Date.now() - stoppedAt).toBeGreaterThanOrEqual(LEASE_MS - 50);

    expect(steps).toEqual([
      "privacy",
      "owner rules",
      "owners told",
      "label rules",
      "runbooks",
      "on-call rules",
      "first responder",
      "paging",
      "grouping",
      "monitor status",
      "pause monitoring",
      "channels",
      "Incident Created",
      "note",
      "held messages",
      "video calls",
      "sla",
      "reminders",
      "ai",
      "remediation",
    ]);

    // Should the server come back to it, the job has taken over: it does nothing more.
    expect(await handle.handOver()).toBe(HandOverResult.TakenOver);
  });

  test("REGRESSION (AC2): a thousand incidents created in a loop - a worker runs no more of their follow-up jobs at once than its concurrency, and runs every one", async () => {
    const concurrency: number = 8;
    let running: number = 0;
    let mostAtOnce: number = 0;
    let done: number = 0;

    jest
      .spyOn(IncidentService, "runCreatedFollowUpJob")
      .mockImplementation(async (): Promise<void> => {
        running++;
        mostAtOnce = Math.max(mostAtOnce, running);
        // A Slack that takes its time.
        await sleep(5);
        running--;
        done++;
      });

    const projectId: ObjectID = project();
    const handles: Array<RecordCreatedFollowUpHandle> = [];

    for (let index: number = 0; index < 1000; index++) {
      handles.push(created({ projectId: projectId }).handle);
    }

    const handedOver: Array<HandOverResult> = await Promise.all(
      handles.map((handle: RecordCreatedFollowUpHandle) => {
        return handle.handOver();
      }),
    );
    expect(
      handedOver.filter((result: HandOverResult): boolean => {
        return result === HandOverResult.Job;
      }),
    ).toHaveLength(1000);

    startWorker(concurrency);
    await waitUntil(() => {
      return done >= 1000;
    }, 60_000);

    expect(done).toBe(1000);
    expect(mostAtOnce).toBeLessThanOrEqual(concurrency);
    expect(mostAtOnce).toBeGreaterThan(1);
  }, 120_000);

  test("a project in a storm does not hold up another project's incident: it runs among the first, not after the storm", async () => {
    const ran: Array<Ran> = [];
    recordingRuns(ran);

    const stormProject: ObjectID = project();
    const storm: Array<{
      handle: RecordCreatedFollowUpHandle;
      incidentId: ObjectID;
    }> = [];
    for (let index: number = 0; index < 50; index++) {
      storm.push(created({ projectId: stormProject }));
    }
    for (const record of storm) {
      // Numbered in the order they were made.
      expect(await record.handle.isQueued()).toBe(true);
    }

    const quiet: {
      handle: RecordCreatedFollowUpHandle;
      incidentId: ObjectID;
    } = created({ projectId: project() });

    for (const record of [...storm, quiet]) {
      expect(await record.handle.handOver()).toBe(HandOverResult.Job);
    }

    // The hand-over keeps each job's place in its project's line.
    const quietJob: BullMQ.Job | undefined = await queue.getJob(
      RecordCreatedFollowUp.getJobId(
        CreatedRecordType.Incident,
        quiet.incidentId,
      ),
    );
    const lastOfStorm: BullMQ.Job | undefined = await queue.getJob(
      RecordCreatedFollowUp.getJobId(
        CreatedRecordType.Incident,
        storm[storm.length - 1]!.incidentId,
      ),
    );
    expect(quietJob?.priority).toBe(1);
    expect(lastOfStorm?.priority).toBe(50);

    startWorker(1);
    await waitUntil(() => {
      return ran.length >= 3;
    }, 10_000);

    expect(
      ran.slice(0, 2).map((run: Ran): string => {
        return run.recordId;
      }),
    ).toContain(quiet.incidentId.toString());
  });
});

interface EpisodeKind {
  name: string;
  service: typeof IncidentEpisodeService | typeof AlertEpisodeService;
  recordType: CreatedRecordType;
  episode: (
    episodeId: ObjectID,
    projectId: ObjectID,
  ) => IncidentEpisode | AlertEpisode;
  privacyRules: unknown;
  ownerRules: unknown;
  labelRules: unknown;
  onCallRules: unknown;
  timeline: unknown;
}

const EPISODE_KINDS: Array<EpisodeKind> = [
  {
    name: "incident episode",
    service: IncidentEpisodeService,
    recordType: CreatedRecordType.IncidentEpisode,
    episode: (episodeId: ObjectID, projectId: ObjectID): IncidentEpisode => {
      const episode: IncidentEpisode = new IncidentEpisode();
      episode.id = episodeId;
      episode.projectId = projectId;
      episode.currentIncidentStateId = ObjectID.generate();
      episode.createdAt = new Date();
      return episode;
    },
    privacyRules: IncidentEpisodePrivacyRuleEngineService,
    ownerRules: IncidentEpisodeOwnerRuleEngineService,
    labelRules: IncidentEpisodeLabelRuleEngineService,
    onCallRules: IncidentEpisodeOnCallRuleEngineService,
    timeline: IncidentEpisodeStateTimelineService,
  },
  {
    name: "alert episode",
    service: AlertEpisodeService,
    recordType: CreatedRecordType.AlertEpisode,
    episode: (episodeId: ObjectID, projectId: ObjectID): AlertEpisode => {
      const episode: AlertEpisode = new AlertEpisode();
      episode.id = episodeId;
      episode.projectId = projectId;
      episode.currentAlertStateId = ObjectID.generate();
      episode.createdAt = new Date();
      return episode;
    },
    privacyRules: AlertEpisodePrivacyRuleEngineService,
    ownerRules: AlertEpisodeOwnerRuleEngineService,
    labelRules: AlertEpisodeLabelRuleEngineService,
    onCallRules: AlertEpisodeOnCallRuleEngineService,
    timeline: AlertEpisodeStateTimelineService,
  },
];

describe.each(EPISODE_KINDS)(
  "a new $name's follow-up job on BullMQ (#12531)",
  (kind: EpisodeKind) => {
    test("REGRESSION (AC1): the server stops part-way through the episode's first steps - its job takes every step not done over once the lease runs out: its first state, owners, rules, pages, channels and Episode Created", async () => {
      const steps: Array<string> = [];
      const log: (name: string) => () => Promise<undefined> = (
        name: string,
      ): (() => Promise<undefined>) => {
        return async (): Promise<undefined> => {
          steps.push(name);
          return undefined;
        };
      };
      // Stands a step in: logged, answering `result`.
      const standIn: (
        target: unknown,
        method: string,
        run: () => Promise<unknown>,
      ) => void = (
        target: unknown,
        method: string,
        run: () => Promise<unknown>,
      ): void => {
        jest
          .spyOn(target as Record<string, () => Promise<unknown>>, method)
          .mockImplementation(run as never);
      };

      const projectId: ObjectID = project();
      const episodeId: ObjectID = ObjectID.generate();
      const episode: IncidentEpisode | AlertEpisode = kind.episode(
        episodeId,
        projectId,
      );

      // The handle the create's own begin answers, to stop its lease with.
      const realBegin: typeof RecordCreatedFollowUp.begin =
        RecordCreatedFollowUp.begin.bind(RecordCreatedFollowUp);
      let handle: RecordCreatedFollowUpHandle | undefined = undefined;
      jest
        .spyOn(RecordCreatedFollowUp, "begin")
        .mockImplementation(
          (data: Parameters<typeof RecordCreatedFollowUp.begin>[0]) => {
            handle = realBegin(data);
            return handle;
          },
        );

      standIn(kind.privacyRules, "applyRulesToEpisode", log("privacy"));
      /*
       * Its first state: where the episode was made, it never finishes -
       * that server stopped there. Its job writes it.
       */
      let serverStopped: boolean = false;
      standIn(kind.service, "changeEpisodeState", async (): Promise<void> => {
        if (!serverStopped) {
          serverStopped = true;
          steps.push("first state, as the server stopped");
          return new Promise<void>(() => {
            // never answers
          });
        }
        steps.push("first state");
      });
      standIn(
        OwnerRuleAssignment,
        "addOwnersPickedOnCreate",
        log("owners picked"),
      );
      standIn(kind.ownerRules, "applyRulesToEpisode", log("owner rules"));
      standIn(kind.labelRules, "applyRulesToEpisode", log("label rules"));
      standIn(kind.onCallRules, "applyRulesToEpisode", log("on-call rules"));
      standIn(
        kind.service,
        "executeEpisodeOnCallDutyPoliciesAsync",
        log("paging"),
      );
      standIn(
        kind.service,
        "handleEpisodeWorkspaceOperationsAsync",
        async (): Promise<Array<never>> => {
          steps.push("channels");
          return [];
        },
      );
      standIn(kind.service, "createEpisodeCreatedFeed", log("Episode Created"));
      standIn(ChannelMembersNotAddedNotice, "noteAll", log("note"));
      standIn(WorkspaceCreatedMessageFirst, "hold", async () => {});
      standIn(WorkspaceCreatedMessageFirst, "postHeld", log("held messages"));

      // What the job reads.
      standIn(kind.service, "readCreatedEpisodeForFollowUp", async () => {
        return episode;
      });
      standIn(kind.service, "isEpisodeResolved", async () => {
        return false;
      });
      standIn(kind.timeline, "countBy", async () => {
        return new PositiveNumber(0);
      });

      startWorker(2);

      const onCreate: OnCreate<IncidentEpisode | AlertEpisode> = {
        createBy: {
          data: episode,
          props: { isRoot: true },
        },
        carryForward: { startingStage: StartingStage.Open },
      };
      await (
        kind.service as unknown as {
          onCreateSuccess: (
            onCreate: OnCreate<IncidentEpisode | AlertEpisode>,
            createdItem: IncidentEpisode | AlertEpisode,
          ) => Promise<unknown>;
        }
      ).onCreateSuccess(onCreate, episode);

      expect(handle).toBeDefined();
      expect(await handle!.isQueued()).toBe(true);

      // Its privacy was done there, and told to its job.
      const jobId: string = RecordCreatedFollowUp.getJobId(
        kind.recordType,
        episodeId,
      );
      let toldDone: Array<string> = [];
      for (let read: number = 0; read < 200; read++) {
        const job: BullMQ.Job | undefined = await queue.getJob(jobId);
        toldDone = ((job?.progress as { done?: Array<string> } | undefined)
          ?.done || []) as Array<string>;
        if (serverStopped && toldDone.includes("privacy")) {
          break;
        }
        await sleep(25);
      }
      expect(toldDone).toEqual(["privacy"]);
      expect(steps).toEqual(["privacy", "first state, as the server stopped"]);

      // The server stops: its lease is no longer kept, and nothing is handed over.
      (handle! as unknown as { stopHeartbeat: () => void }).stopHeartbeat();
      const stoppedAt: number = Date.now();

      await waitUntil(() => {
        return steps.includes("held messages");
      }, LEASE_MS + 5000);

      // Not before the lease ran out: the server might still have handed it over.
      expect(Date.now() - stoppedAt).toBeGreaterThanOrEqual(LEASE_MS - 50);

      // Every step not done, once, in order - its privacy not again.
      expect(steps).toEqual([
        "privacy",
        "first state, as the server stopped",
        "first state",
        "owners picked",
        "owner rules",
        "label rules",
        "on-call rules",
        "paging",
        "channels",
        "Episode Created",
        "note",
        "held messages",
      ]);

      // Should the server come back to it, the job has taken over: it does nothing more.
      expect(await handle!.handOver()).toBe(HandOverResult.TakenOver);
    });
  },
);
