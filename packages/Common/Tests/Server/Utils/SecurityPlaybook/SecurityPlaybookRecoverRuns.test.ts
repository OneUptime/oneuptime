import Queue from "../../../../Server/Infrastructure/Queue";
import SecurityCaseFeedService from "../../../../Server/Services/SecurityCaseFeedService";
import SecurityPlaybookRunService from "../../../../Server/Services/SecurityPlaybookRunService";
import { type FindOperator } from "../../../../Server/Types/Database/QueryHelper";
import logger from "../../../../Server/Utils/Logger";
import SecurityPlaybookEngine, {
  SECURITY_PLAYBOOK_RUN_JOB,
  SECURITY_PLAYBOOK_STALE_QUEUED_MS,
  SECURITY_PLAYBOOK_STALE_RUNNING_MS,
} from "../../../../Server/Utils/SecurityPlaybook/SecurityPlaybookEngine";
import SecurityPlaybookRun from "../../../../Models/DatabaseModels/SecurityPlaybookRun";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../../../Types/ObjectID";
import SecurityPlaybookRunStatus from "../../../../Types/SecurityPlaybook/SecurityPlaybookRunStatus";
import { getJestSpyOn } from "../../../Spy";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * THE PLAYBOOK RUNS' SAFETY NET READS THE RUNS IT IS FOR, THE LONGEST
 * WAITING FIRST (#12157).
 *
 * Every minute SecurityPlaybooks:RecoverRuns queues again a run Queued for
 * two minutes (its job was lost) and fails one Running for thirty with
 * nothing said (its worker dropped it). It read the newest 500 Queued runs
 * and the newest 500 Running ones - no sort is newest first - and judged
 * their age in JavaScript: past 500, the oldest, the ones it is for, were
 * never read. Now Postgres is asked for those runs only, the longest
 * waiting first.
 *
 * The runs are held in memory by a stand-in for the service's findBy that
 * reads the query as Postgres would: the status, the updatedAt bound, the
 * sort - newest first when none is given, as DatabaseService reads it - and
 * the limit.
 */

type Spy = ReturnType<typeof getJestSpyOn>;

interface Run {
  id: ObjectID;
  status: SecurityPlaybookRunStatus;
  createdAt: Date;
  updatedAt: Date;
}

interface Read {
  query: Record<string, unknown>;
  sort?: Record<string, SortOrder> | undefined;
  limit: number;
}

const MINUTE_MS: number = 60 * 1000;

let runs: Array<Run> = [];
let findBy: Spy;
let cas: Spy;
let enqueue: Spy;

function minutesAgo(minutes: number): Date {
  return new Date(Date.now() - minutes * MINUTE_MS);
}

// `count` runs, made a second apart from `createdAt`, last written at `updatedAt`.
function addRuns(data: {
  count: number;
  status: SecurityPlaybookRunStatus;
  createdAt: Date;
  updatedAt: Date;
}): Array<Run> {
  const added: Array<Run> = Array.from(
    { length: data.count },
    (_: unknown, index: number): Run => {
      return {
        id: ObjectID.generate(),
        status: data.status,
        createdAt: new Date(data.createdAt.getTime() + index * 1000),
        updatedAt: data.updatedAt,
      };
    },
  );

  runs.push(...added);
  return added;
}

// The bound a "(column < :p)" condition holds, or none.
function boundOf(operator: unknown): Date | undefined {
  if (!operator) {
    return undefined;
  }

  expect((operator as FindOperator<Date>).getSql!("column")).toMatch(
    /^\(column < :[A-Za-z0-9_]+\)$/,
  );

  return Object.values(
    (operator as FindOperator<Date>).objectLiteralParameters || {},
  )[0] as Date;
}

function reads(): Array<Read> {
  return findBy.mock.calls.map((call: Array<unknown>): Read => {
    return call[0] as Read;
  });
}

function idsOf(list: Array<Run>): Array<string> {
  return list
    .map((run: Run): string => {
      return run.id.toString();
    })
    .sort();
}

function queuedAgain(): Array<string> {
  return enqueue.mock.calls
    .map((call: Array<unknown>): string => {
      return (call[3] as { runId: string }).runId;
    })
    .sort();
}

beforeEach(() => {
  runs = [];

  for (const level of ["debug", "info", "warn", "error"] as const) {
    getJestSpyOn(logger, level).mockImplementation(() => {
      return undefined;
    });
  }

  findBy = getJestSpyOn(
    SecurityPlaybookRunService,
    "findBy",
  ).mockImplementation(
    async (read: Read): Promise<Array<SecurityPlaybookRun>> => {
      const before: Date | undefined = boundOf(read.query["updatedAt"]);
      const isOldestFirst: boolean =
        read.sort?.["updatedAt"] === SortOrder.Ascending;

      return runs
        .filter((run: Run): boolean => {
          return (
            run.status === read.query["status"] &&
            (!before || run.updatedAt.getTime() < before.getTime())
          );
        })
        .sort((a: Run, b: Run): number => {
          return isOldestFirst
            ? a.updatedAt.getTime() - b.updatedAt.getTime()
            : b.createdAt.getTime() - a.createdAt.getTime();
        })
        .slice(0, read.limit)
        .map((run: Run): SecurityPlaybookRun => {
          const model: SecurityPlaybookRun = new SecurityPlaybookRun();
          model.id = run.id;
          model.updatedAt = run.updatedAt;
          model.projectId = ObjectID.generate();
          model.securityCaseId = ObjectID.generate();
          model.playbookName = "Contain the host";
          return model;
        });
    },
  );

  // Queued again, or failed: the run as the compare-and-set leaves it.
  cas = getJestSpyOn(
    SecurityPlaybookRunService,
    "compareAndSetColumnsByIdWithoutHooks",
  ).mockImplementation(
    async (write: {
      id: ObjectID;
      data: { status: SecurityPlaybookRunStatus };
      expectedData: { status: SecurityPlaybookRunStatus };
    }): Promise<boolean> => {
      const run: Run | undefined = runs.find((candidate: Run): boolean => {
        return candidate.id.toString() === write.id.toString();
      });

      if (!run || run.status !== write.expectedData.status) {
        return false;
      }

      run.status = write.data.status;
      run.updatedAt = new Date();
      return true;
    },
  );

  enqueue = getJestSpyOn(Queue, "addJob").mockResolvedValue({} as never);
  getJestSpyOn(
    SecurityCaseFeedService,
    "createSecurityCaseFeedItem",
  ).mockResolvedValue({} as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("SecurityPlaybookEngine.recoverRuns", () => {
  test("asks for the Queued runs two minutes quiet, then the Running ones thirty, each the longest waiting first", async () => {
    const before: number = Date.now();

    await SecurityPlaybookEngine.recoverRuns();

    const [queued, running] = reads();

    expect(queued!.query["status"]).toBe(SecurityPlaybookRunStatus.Queued);
    expect(running!.query["status"]).toBe(SecurityPlaybookRunStatus.Running);

    for (const [read, staleAfter] of [
      [queued!, SECURITY_PLAYBOOK_STALE_QUEUED_MS],
      [running!, SECURITY_PLAYBOOK_STALE_RUNNING_MS],
    ] as const) {
      const bound: number = boundOf(read.query["updatedAt"])!.getTime();

      expect(bound).toBeGreaterThanOrEqual(before - staleAfter);
      expect(bound).toBeLessThanOrEqual(Date.now() - staleAfter);
      expect(read.sort).toEqual({ updatedAt: SortOrder.Ascending });
      expect(read.limit).toBe(500);
    }
  });

  test("with 1,000 runs queued just now, made after 10 whose job was lost, the 10 are queued again in the first run", async () => {
    const lost: Array<Run> = addRuns({
      count: 10,
      status: SecurityPlaybookRunStatus.Queued,
      createdAt: minutesAgo(15),
      updatedAt: minutesAgo(10),
    });
    addRuns({
      count: 1000,
      status: SecurityPlaybookRunStatus.Queued,
      createdAt: minutesAgo(1),
      updatedAt: new Date(),
    });

    await SecurityPlaybookEngine.recoverRuns();

    expect(queuedAgain()).toEqual(idsOf(lost));
    expect(enqueue.mock.calls[0]![2]).toBe(SECURITY_PLAYBOOK_RUN_JOB);
  });

  test("with 1,000 runs that spoke five minutes ago, made after 10 their worker dropped, the 10 are failed in the first run", async () => {
    const dropped: Array<Run> = addRuns({
      count: 10,
      status: SecurityPlaybookRunStatus.Running,
      createdAt: minutesAgo(50),
      updatedAt: minutesAgo(45),
    });
    addRuns({
      count: 1000,
      status: SecurityPlaybookRunStatus.Running,
      createdAt: minutesAgo(6),
      updatedAt: minutesAgo(5),
    });

    await SecurityPlaybookEngine.recoverRuns();

    expect(
      idsOf(
        runs.filter((run: Run): boolean => {
          return run.status === SecurityPlaybookRunStatus.Failed;
        }),
      ),
    ).toEqual(idsOf(dropped));
  });

  test("runs queued or running as they should be are neither read nor touched", async () => {
    addRuns({
      count: 1000,
      status: SecurityPlaybookRunStatus.Queued,
      createdAt: minutesAgo(1),
      updatedAt: new Date(),
    });
    addRuns({
      count: 1000,
      status: SecurityPlaybookRunStatus.Running,
      createdAt: minutesAgo(6),
      updatedAt: minutesAgo(5),
    });

    await SecurityPlaybookEngine.recoverRuns();

    const handedBack: Array<unknown> = await Promise.all(
      findBy.mock.results.map((result: { value: unknown }) => {
        return result.value;
      }),
    );

    expect((handedBack as Array<Array<unknown>>).flat()).toHaveLength(0);
    expect(cas).not.toHaveBeenCalled();
    expect(enqueue).not.toHaveBeenCalled();
  });

  test("a run claimed since it was read is left to its worker: not queued again", async () => {
    const [lost] = addRuns({
      count: 1,
      status: SecurityPlaybookRunStatus.Queued,
      createdAt: minutesAgo(15),
      updatedAt: minutesAgo(10),
    });

    cas.mockImplementationOnce(async (): Promise<boolean> => {
      lost!.status = SecurityPlaybookRunStatus.Running;
      return false;
    });

    await SecurityPlaybookEngine.recoverRuns();

    expect(enqueue).not.toHaveBeenCalled();
  });
});
