import AIInvestigationQueue, {
  BACKGROUND_RUN_JOB_PRIORITY,
  POLLER_BATCHES_PER_TICK,
  QUEUED_RUN_TYPES,
  QueuedRunRef,
  RUN_JOB_PRIORITY_SPAN,
} from "../../../../Server/Utils/AI/SRE/InvestigationQueue";
import AIRunService from "../../../../Server/Services/AIRunService";
import Queue from "../../../../Server/Infrastructure/Queue";
import logger from "../../../../Server/Utils/Logger";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import ObjectID from "../../../../Types/ObjectID";
import PositiveNumber from "../../../../Types/PositiveNumber";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * THE AI QUEUE IS SHARED FAIRLY ACROSS PROJECTS (#12350).
 *
 * Every project's incident and alert RCAs went to the workers' one queue at
 * the same priority, first come first served: a storm of 500 alerts in one
 * project took every worker slot, and another project's incident, sent a
 * minute later, waited behind all 500 - long enough to be expired after 30
 * minutes in the queue. Now a run's job is numbered by how many of its
 * project's runs of the same kind are waiting or running, so the storm takes
 * the workers' slots in turn with every other project's runs; and the
 * poller, which sent the 10 oldest due runs a minute, reads the oldest of
 * the projects a full batch did not reach too.
 *
 * AIInvestigationQueueFairShareValkey.test.ts runs the same jobs through a
 * real BullMQ queue.
 */

type CountQuery = Record<string, unknown>;

function countQueryOf(countBy: jest.SpyInstance, call: number = 0): CountQuery {
  return (countBy.mock.calls[call]![0] as { query: CountQuery }).query;
}

function priorityOf(addJob: jest.SpyInstance, call: number = 0): number {
  return (addJob.mock.calls[call]![4] as { priority: number }).priority;
}

// The SQL a query operator stands for, on a column named "column".
function sqlOf(operator: unknown): string {
  return (operator as { getSql: (alias: string) => string }).getSql("column");
}

// The values a query operator carries.
function valuesOf(operator: unknown): string {
  return JSON.stringify(
    (operator as { objectLiteralParameters?: unknown })
      .objectLiteralParameters ?? null,
  );
}

function run(overrides: Partial<QueuedRunRef> = {}): QueuedRunRef {
  return {
    id: ObjectID.generate(),
    projectId: ObjectID.generate(),
    attemptCount: 0,
    handedBackCount: 0,
    runType: AIRunType.Investigation,
    ...overrides,
  };
}

let addJob: jest.SpyInstance;

beforeEach(() => {
  addJob = jest.spyOn(Queue, "addJob").mockResolvedValue({} as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a run's job is numbered by its project's runs of the same kind ahead of it", () => {
  test("an incident RCA's number is how many of its project's incident RCAs are waiting or running - but itself", async () => {
    const countBy: jest.SpyInstance = jest
      .spyOn(AIRunService, "countBy")
      .mockResolvedValue(new PositiveNumber(7));
    const incident: QueuedRunRef = run({
      triggeredByIncidentId: ObjectID.generate(),
    });

    await AIInvestigationQueue.sendToWorkers(incident);

    expect(priorityOf(addJob)).toBe(7);

    const query: CountQuery = countQueryOf(countBy);

    expect(query["projectId"]).toBe(incident.projectId);
    expect(sqlOf(query["_id"])).toContain("!=");
    expect(valuesOf(query["_id"])).toContain(incident.id.toString());
    expect(valuesOf(query["status"])).toContain(AIRunStatus.Queued);
    expect(valuesOf(query["status"])).toContain(AIRunStatus.Running);
    expect(valuesOf(query["status"])).not.toContain(AIRunStatus.Completed);
    expect(query["runType"]).toBe(AIRunType.Investigation);
    // The incident lane: its project's alert storm is not ahead of it.
    expect(sqlOf(query["triggeredByIncidentId"])).toContain("IS NOT NULL");
    expect(sqlOf(query["triggeredByAlertId"])).toContain("IS NULL");
    expect(sqlOf(query["triggeredByAlertId"])).not.toContain("NOT");
    expect(countBy.mock.calls[0]![0]).toEqual(
      expect.objectContaining({
        props: expect.objectContaining({ isRoot: true }),
      }),
    );
  });

  test("an alert RCA's are its project's alert RCAs", async () => {
    const countBy: jest.SpyInstance = jest
      .spyOn(AIRunService, "countBy")
      .mockResolvedValue(new PositiveNumber(3));

    await AIInvestigationQueue.sendToWorkers(
      run({ triggeredByAlertId: ObjectID.generate() }),
    );

    expect(priorityOf(addJob)).toBe(3);

    const query: CountQuery = countQueryOf(countBy);

    expect(query["runType"]).toBe(AIRunType.Investigation);
    expect(sqlOf(query["triggeredByAlertId"])).toContain("IS NOT NULL");
    expect(sqlOf(query["triggeredByIncidentId"])).not.toContain("NOT");
  });

  test("a remediation plan's or execution's are its project's remediation plans and executions, after every RCA", async () => {
    const countBy: jest.SpyInstance = jest
      .spyOn(AIRunService, "countBy")
      .mockResolvedValue(new PositiveNumber(2));

    await AIInvestigationQueue.sendToWorkers(
      run({
        runType: AIRunType.RemediationExecution,
        triggeredByIncidentId: ObjectID.generate(),
        triggeredByAutoRemediationSuggestionId: ObjectID.generate(),
      }),
    );

    expect(priorityOf(addJob)).toBe(BACKGROUND_RUN_JOB_PRIORITY + 2);

    const query: CountQuery = countQueryOf(countBy);

    expect(valuesOf(query["runType"])).toContain(AIRunType.RemediationPlan);
    expect(valuesOf(query["runType"])).toContain(
      AIRunType.RemediationExecution,
    );
    expect(valuesOf(query["runType"])).not.toContain(AIRunType.Investigation);
    // Any lane: a project's remediation is one line, whatever it fixes.
    expect(query["triggeredByIncidentId"]).toBeUndefined();
    expect(query["triggeredByAlertId"]).toBeUndefined();
  });

  test("insight triage's are its project's other work outside incidents and alerts, after every RCA", async () => {
    const countBy: jest.SpyInstance = jest
      .spyOn(AIRunService, "countBy")
      .mockResolvedValue(new PositiveNumber(4));

    await AIInvestigationQueue.sendToWorkers(
      run({ triggeredByAiInsightId: ObjectID.generate() }),
    );

    expect(priorityOf(addJob)).toBe(BACKGROUND_RUN_JOB_PRIORITY + 4);

    const query: CountQuery = countQueryOf(countBy);

    for (const runType of QUEUED_RUN_TYPES) {
      expect(valuesOf(query["runType"])).toContain(runType);
    }

    expect(sqlOf(query["triggeredByIncidentId"])).not.toContain("NOT");
    expect(sqlOf(query["triggeredByAlertId"])).not.toContain("NOT");
  });

  test("past the span's last number a project's runs share it: an RCA never goes behind background work", async () => {
    const countBy: jest.SpyInstance = jest.spyOn(AIRunService, "countBy");

    for (const [ahead, expected] of [
      [0, 0],
      [RUN_JOB_PRIORITY_SPAN - 2, RUN_JOB_PRIORITY_SPAN - 2],
      [RUN_JOB_PRIORITY_SPAN - 1, RUN_JOB_PRIORITY_SPAN - 1],
      [RUN_JOB_PRIORITY_SPAN, RUN_JOB_PRIORITY_SPAN - 1],
      [250_000, RUN_JOB_PRIORITY_SPAN - 1],
    ] as Array<[number, number]>) {
      countBy.mockResolvedValueOnce(new PositiveNumber(ahead));

      expect(
        await AIInvestigationQueue.getJobPriority(
          run({ triggeredByAlertId: ObjectID.generate() }),
        ),
      ).toBe(expected);
    }

    countBy.mockResolvedValueOnce(new PositiveNumber(250_000));

    expect(
      await AIInvestigationQueue.getJobPriority(
        run({ triggeredByAiInsightId: ObjectID.generate() }),
      ),
    ).toBe(BACKGROUND_RUN_JOB_PRIORITY + RUN_JOB_PRIORITY_SPAN - 1);
    // BullMQ's highest priority number.
    expect(
      BACKGROUND_RUN_JOB_PRIORITY + RUN_JOB_PRIORITY_SPAN - 1,
    ).toBeLessThan(2_097_152);
  });

  test("a count that fails sends the job all the same, at its kind's first number", async () => {
    jest
      .spyOn(AIRunService, "countBy")
      .mockRejectedValue(new Error("database unavailable"));
    const logError: jest.SpyInstance = jest
      .spyOn(logger, "error")
      .mockImplementation((): void => {
        return undefined;
      });

    await expect(
      AIInvestigationQueue.sendToWorkers(
        run({ triggeredByIncidentId: ObjectID.generate() }),
      ),
    ).resolves.toBeUndefined();
    await AIInvestigationQueue.sendToWorkers(
      run({ triggeredByAiInsightId: ObjectID.generate() }),
    );

    expect(addJob).toHaveBeenCalledTimes(2);
    expect(priorityOf(addJob, 0)).toBe(0);
    expect(priorityOf(addJob, 1)).toBe(BACKGROUND_RUN_JOB_PRIORITY);
    expect(logError).toHaveBeenCalled();
  });

  /*
   * The order a worker takes jobs in, as BullMQ keeps it: priority 0 first,
   * in the order sent, then the lowest number, in the order sent.
   */
  function workerOrder(
    jobs: Array<{ name: string; priority: number }>,
  ): Array<string> {
    return jobs
      .map((job: { name: string; priority: number }, sent: number) => {
        return { ...job, sent };
      })
      .sort(
        (
          a: { priority: number; sent: number },
          b: { priority: number; sent: number },
        ): number => {
          return a.priority - b.priority || a.sent - b.sent;
        },
      )
      .map((job: { name: string }): string => {
        return job.name;
      });
  }

  test("a storm of 500 alerts in one project leaves another project's incident second in line, not 501st", async () => {
    // The runs waiting or running, as AIRun holds them: each project's own.
    const inFlight: Array<{ id: string; projectId: string }> = [];

    jest
      .spyOn(AIRunService, "countBy")
      .mockImplementation(async (data: unknown): Promise<PositiveNumber> => {
        const query: CountQuery = (data as { query: CountQuery }).query;
        const projectId: string = String(query["projectId"]);
        const self: string = valuesOf(query["_id"]);

        return new PositiveNumber(
          inFlight.filter(
            (entry: { id: string; projectId: string }): boolean => {
              return entry.projectId === projectId && !self.includes(entry.id);
            },
          ).length,
        );
      });

    const stormProject: ObjectID = ObjectID.generate();
    const otherProject: ObjectID = ObjectID.generate();
    const sent: Array<{ name: string; priority: number }> = [];

    async function send(name: string, queued: QueuedRunRef): Promise<void> {
      inFlight.push({
        id: queued.id.toString(),
        projectId: queued.projectId.toString(),
      });
      await AIInvestigationQueue.sendToWorkers(queued);
      sent.push({ name, priority: priorityOf(addJob, sent.length) });
    }

    for (let index: number = 0; index < 500; index++) {
      await send(
        `storm-${index}`,
        run({
          projectId: stormProject,
          triggeredByAlertId: ObjectID.generate(),
        }),
      );
    }

    await send(
      "other-incident",
      run({
        projectId: otherProject,
        triggeredByIncidentId: ObjectID.generate(),
      }),
    );

    const order: Array<string> = workerOrder(sent);

    expect(order.indexOf("other-incident")).toBe(1);
    // The storm's own alerts still start in the order they came.
    expect(
      order.filter((name: string): boolean => {
        return name.startsWith("storm-");
      }),
    ).toEqual(
      Array.from({ length: 500 }).map((_: unknown, index: number): string => {
        return `storm-${index}`;
      }),
    );
  });
});

describe("the poller reads the oldest due runs of every project, not only of the busiest", () => {
  function queuedRunsOf(projectId: ObjectID, count: number): Array<AIRun> {
    return Array.from({ length: count }).map((): AIRun => {
      return {
        id: ObjectID.generate(),
        projectId,
        attemptCount: 0,
        handedBackCount: 0,
        runType: AIRunType.Investigation,
        triggeredByAlertId: ObjectID.generate(),
      } as unknown as AIRun;
    });
  }

  function queriesOf(findBy: jest.SpyInstance): Array<Record<string, unknown>> {
    // The first read is the expiry sweep's.
    return findBy.mock.calls.slice(1).map((call: Array<unknown>) => {
      return (call[0] as { query: Record<string, unknown> }).query;
    });
  }

  test("a full batch of one project's runs is followed by the oldest of the projects it did not reach", async () => {
    const busy: ObjectID = ObjectID.generate();
    const quiet: ObjectID = ObjectID.generate();
    const findBy: jest.SpyInstance = jest
      .spyOn(AIRunService, "findBy")
      // Nothing expired; a full batch of the busy project's; the quiet one's.
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce(queuedRunsOf(busy, 10))
      .mockResolvedValueOnce(queuedRunsOf(quiet, 1));
    const sendToWorkers: jest.SpyInstance = jest
      .spyOn(AIInvestigationQueue, "sendToWorkers")
      .mockResolvedValue(undefined);

    await AIInvestigationQueue.processQueuedRuns();

    // The quiet project's batch was not full: every due run was read.
    expect(findBy).toHaveBeenCalledTimes(3);

    const [first, second] = queriesOf(findBy);

    expect(first!["projectId"]).toBeUndefined();
    expect(sqlOf(second!["projectId"])).toContain("NOT IN");
    expect(valuesOf(second!["projectId"])).toContain(busy.toString());
    // Still only the due Queued runs.
    expect(second!["status"]).toBe(AIRunStatus.Queued);
    expect(second!["retryAt"]).toBeDefined();
    expect(
      (findBy.mock.calls[2]![0] as { sort: unknown; limit: number }).sort,
    ).toEqual(expect.objectContaining({ createdAt: expect.anything() }));

    expect(sendToWorkers).toHaveBeenCalledTimes(11);
    expect(sendToWorkers).toHaveBeenLastCalledWith(
      expect.objectContaining({ projectId: quiet }),
    );
  });

  test("each batch leaves out every project the tick reached before it", async () => {
    const projects: Array<ObjectID> = [
      ObjectID.generate(),
      ObjectID.generate(),
      ObjectID.generate(),
    ];
    const findBy: jest.SpyInstance = jest
      .spyOn(AIRunService, "findBy")
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce(queuedRunsOf(projects[0]!, 10))
      .mockResolvedValueOnce([
        ...queuedRunsOf(projects[1]!, 6),
        ...queuedRunsOf(projects[2]!, 4),
      ])
      .mockResolvedValueOnce([]);
    jest
      .spyOn(AIInvestigationQueue, "sendToWorkers")
      .mockResolvedValue(undefined);

    await AIInvestigationQueue.processQueuedRuns();

    const third: Record<string, unknown> = queriesOf(findBy)[2]!;

    for (const projectId of projects) {
      expect(valuesOf(third["projectId"])).toContain(projectId.toString());
    }
  });

  test(`a tick reads at most ${POLLER_BATCHES_PER_TICK} batches, however many projects have runs waiting`, async () => {
    const findBy: jest.SpyInstance = jest
      .spyOn(AIRunService, "findBy")
      .mockImplementation(async (data: unknown): Promise<Array<AIRun>> => {
        // The expiry sweep finds nothing; every batch is full.
        return (data as { query: Record<string, unknown> }).query["createdAt"]
          ? []
          : queuedRunsOf(ObjectID.generate(), 10);
      });
    const sendToWorkers: jest.SpyInstance = jest
      .spyOn(AIInvestigationQueue, "sendToWorkers")
      .mockResolvedValue(undefined);

    await AIInvestigationQueue.processQueuedRuns();

    expect(findBy).toHaveBeenCalledTimes(1 + POLLER_BATCHES_PER_TICK);
    expect(sendToWorkers).toHaveBeenCalledTimes(10 * POLLER_BATCHES_PER_TICK);
  });

  test("a batch that is not full ends the tick: one read, as before, when few runs wait", async () => {
    const findBy: jest.SpyInstance = jest
      .spyOn(AIRunService, "findBy")
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce(queuedRunsOf(ObjectID.generate(), 9));
    jest
      .spyOn(AIInvestigationQueue, "sendToWorkers")
      .mockResolvedValue(undefined);

    await AIInvestigationQueue.processQueuedRuns();

    expect(findBy).toHaveBeenCalledTimes(2);
  });
});
