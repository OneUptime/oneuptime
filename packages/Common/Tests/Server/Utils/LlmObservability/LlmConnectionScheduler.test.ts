import LlmConnectionScheduler, {
  LLM_CONNECTION_PULL_JOB,
} from "../../../../Server/Utils/LlmObservability/LlmConnectionScheduler";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import LlmObservabilityConnection from "../../../../Models/DatabaseModels/LlmObservabilityConnection";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../../../Server/Infrastructure/Queue";
import LlmObservabilityConnectionService from "../../../../Server/Services/LlmObservabilityConnectionService";
import QueryHelper from "../../../../Server/Types/Database/QueryHelper";
import logger from "../../../../Server/Utils/Logger";
import { JSONObject } from "../../../../Types/JSON";
import LlmConnectionProvider from "../../../../Types/LlmObservability/LlmConnectionProvider";
import ObjectID from "../../../../Types/ObjectID";

/*
 * When each connection is read: every minute the due connections (never
 * read, or next read in the past) are claimed - their next read moved one
 * interval on - and queued as one job each, deduplicated per connection,
 * with the connection's id as the job's only data. As many as are due, not
 * 100 a minute (#12343).
 */

const NOW: Date = new Date("2026-10-19T15:30:10Z");
const FIRST: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const SECOND: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");

function connection(id: ObjectID): LlmObservabilityConnection {
  const value: LlmObservabilityConnection = new LlmObservabilityConnection();
  value.id = id;
  value.provider = LlmConnectionProvider.OpenAI;
  return value;
}

let findBy: jest.SpiedFunction<typeof LlmObservabilityConnectionService.findBy>;
let query: jest.Mock;
let addJobs: jest.SpiedFunction<typeof Queue.addJobs>;

beforeEach(() => {
  findBy = jest
    .spyOn(LlmObservabilityConnectionService, "findBy")
    .mockResolvedValue([connection(FIRST), connection(SECOND)]);
  query = jest.fn(async (_sql: string, parameters: Array<unknown>) => {
    return (parameters[0] as Array<string>).map((id: string) => {
      return { _id: id };
    });
  });
  jest
    .spyOn(LlmObservabilityConnectionService, "getRepository")
    .mockReturnValue({
      metadata: { tableName: "LlmObservabilityConnection" },
      manager: { query },
    } as never);
  addJobs = jest.spyOn(Queue, "addJobs").mockResolvedValue([] as never);
  jest.spyOn(Queue, "getQueueBacklogSize").mockResolvedValue(0);
  jest.spyOn(logger, "error").mockImplementation((): void => {});
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("LlmConnectionScheduler", () => {
  test("asks for enabled connections whose next read is due or was never set", async () => {
    await LlmConnectionScheduler.enqueueDueConnections(NOW);

    const request: {
      query: JSONObject;
      limit: number;
      props: JSONObject;
      select: JSONObject;
    } = findBy.mock.calls[0]![0] as never;

    expect(request.query["isEnabled"]).toBe(true);
    // A raw operator: due at or before now, or never set.
    const operator: {
      _objectLiteralParameters: JSONObject;
      _getSql: (alias: string) => string;
    } = request.query["nextPullAt"] as never;
    const expected: { _getSql: (alias: string) => string } =
      QueryHelper.lessThanEqualToOrNull(NOW) as never;
    expect(Object.values(operator._objectLiteralParameters)).toEqual([NOW]);
    expect(operator._getSql("nextPullAt").replace(/:\w+/g, ":p")).toBe(
      expected._getSql("nextPullAt").replace(/:\w+/g, ":p"),
    );
    expect(operator._getSql("nextPullAt")).toContain("IS NULL");
    expect(request.limit).toBe(500);
    expect(request.props).toEqual({ isRoot: true });
    // Never the settings or the secrets: the job reads those itself.
    expect(Object.keys(request.select).sort()).toEqual([
      "_id",
      "nextPullAt",
      "provider",
    ]);
  });

  test("claims each one an interval ahead, then queues it with its id only", async () => {
    expect(await LlmConnectionScheduler.enqueueDueConnections(NOW)).toBe(2);

    expect(query.mock.calls[0]![0]).toContain(
      `UPDATE "LlmObservabilityConnection"`,
    );
    expect(query.mock.calls[0]![1]).toEqual([
      [FIRST.toString(), SECOND.toString()],
      [
        new Date(NOW.getTime() + 15 * 60 * 1000).toISOString(),
        new Date(NOW.getTime() + 15 * 60 * 1000).toISOString(),
      ],
      NOW.toISOString(),
    ]);

    expect(addJobs).toHaveBeenCalledTimes(1);
    expect(addJobs.mock.calls[0]![0]).toBe(QueueName.Worker);
    expect(addJobs.mock.calls[0]![1][0]).toEqual({
      jobId: `llm-connection-pull-${FIRST.toString()}-${Math.floor(NOW.getTime() / 60000)}`,
      jobName: LLM_CONNECTION_PULL_JOB,
      data: { connectionId: FIRST.toString() },
      options: {
        attempts: 1,
        deduplication: { id: `llm-connection-pull-${FIRST.toString()}` },
      },
    });

    // Claimed before queued, so a tick running meanwhile cannot queue it again.
    expect(query.mock.invocationCallOrder[0]!).toBeLessThan(
      addJobs.mock.invocationCallOrder[0]!,
    );
  });

  test("reads that cannot be queued are handed back, to be claimed again next minute", async () => {
    addJobs.mockRejectedValueOnce(new Error("redis unavailable"));

    expect(await LlmConnectionScheduler.enqueueDueConnections(NOW)).toBe(0);
    expect(query.mock.calls[1]![0]).toContain(`"released" AS (`);
  });

  test("a connection another tick claimed first is not queued", async () => {
    query.mockResolvedValueOnce([{ _id: SECOND.toString() }]);

    expect(await LlmConnectionScheduler.enqueueDueConnections(NOW)).toBe(1);
    expect(
      addJobs.mock.calls[0]![1].map((job: QueueBulkJobInput) => {
        return job.data["connectionId"];
      }),
    ).toEqual([SECOND.toString()]);
  });

  test("an unknown provider waits 15 minutes", () => {
    const unknown: LlmObservabilityConnection = connection(FIRST);
    unknown.provider = "not-a-provider" as LlmConnectionProvider;

    expect(LlmConnectionScheduler.intervalOf(unknown)).toBe(15);
  });

  test("Read now queues the same job the sweep does, and replaces this minute's read if it is stored still", async () => {
    const addJob: jest.SpiedFunction<typeof Queue.addJob> = jest
      .spyOn(Queue, "addJob")
      .mockResolvedValue(undefined as never);

    await LlmConnectionScheduler.enqueue(FIRST, NOW);

    expect(addJob.mock.calls[0]).toEqual([
      QueueName.Worker,
      `llm-connection-pull-${FIRST.toString()}-${Math.floor(NOW.getTime() / 60000)}`,
      LLM_CONNECTION_PULL_JOB,
      { connectionId: FIRST.toString() },
      {
        attempts: 1,
        deduplication: { id: `llm-connection-pull-${FIRST.toString()}` },
        replaceExisting: true,
      },
    ]);
  });

  test("the same minute gives the same job id; the next minute a new one", () => {
    expect(LlmConnectionScheduler.jobIdOf(FIRST, NOW)).toBe(
      LlmConnectionScheduler.jobIdOf(
        FIRST,
        new Date(NOW.getTime() + 20 * 1000),
      ),
    );
    expect(LlmConnectionScheduler.jobIdOf(FIRST, NOW)).not.toBe(
      LlmConnectionScheduler.jobIdOf(
        FIRST,
        new Date(NOW.getTime() + 60 * 1000),
      ),
    );
  });
});
