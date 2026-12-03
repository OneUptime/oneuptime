import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import Redis, { ClientType } from "../../../Server/Infrastructure/Redis";
import JobDeadline from "../../../Server/Utils/JobDeadline";
import JobRotation, {
  JOB_ROTATION_CURSOR_NAMESPACE,
  JOB_ROTATION_CURSOR_TTL_SECONDS,
  JobRotationResult,
} from "../../../Server/Utils/JobRotation";
import logger from "../../../Server/Utils/Logger";
import ObjectID from "../../../Types/ObjectID";

/*
 * WHERE A JOB THAT GOES THROUGH EVERY TENANT STOPPED, KEPT IN A REAL VALKEY
 * (#12154).
 *
 * A run stopped by its deadline, and the next run of the job - on any
 * worker - carries on just after the last item the first one started. What
 * matters is Valkey's: the place is kept for each job, outlives the run,
 * and runs out on its own.
 *
 * It needs Valkey or Redis: CI's test-setup.sh starts one, and `npm test`
 * exports its settings from config.env. Locally:
 *
 *   docker run -d --rm -p 16918:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16918 \
 *     npx jest Tests/Server/Utils/JobRotationValkey.test.ts
 *
 * Every key it writes is under a job name of its own, and is deleted
 * afterwards.
 */

jest.setTimeout(60_000);

const JOB_NAMES: Array<string> = [];

function newJobName(): string {
  const jobName: string = `Test:JobRotation:${ObjectID.generate().toString()}`;
  JOB_NAMES.push(jobName);
  return jobName;
}

function client(): ClientType {
  return Redis.getClient()!;
}

function cursorKey(jobName: string): string {
  return `${JOB_ROTATION_CURSOR_NAMESPACE}-${jobName}`;
}

// Project ids, as ComputeServiceDependencies goes through them.
const PROJECT_IDS: Array<string> = [
  "0f6b1a3e-0000-4000-8000-000000000007",
  "0f6b1a3e-0000-4000-8000-000000000003",
  "0f6b1a3e-0000-4000-8000-000000000001",
  "0f6b1a3e-0000-4000-8000-000000000005",
  "0f6b1a3e-0000-4000-8000-000000000002",
  "0f6b1a3e-0000-4000-8000-000000000006",
  "0f6b1a3e-0000-4000-8000-000000000004",
];

function sortedProjectIds(): Array<string> {
  return [...PROJECT_IDS].sort();
}

function identity(id: string): string {
  return id;
}

/*
 * A run that works through the projects until `stopAfter` of them were
 * worked, when its deadline passes, as its time limit running out would.
 */
async function runUntil(data: {
  jobName: string;
  stopAfter: number | null;
}): Promise<{ worked: Array<string>; result: JobRotationResult }> {
  const deadline: JobDeadline = new JobDeadline();
  const worked: Array<string> = [];

  const result: JobRotationResult = await JobRotation.forEach({
    jobName: data.jobName,
    items: PROJECT_IDS,
    getKey: identity,
    deadline: deadline,
    work: async (projectId: string): Promise<void> => {
      worked.push(projectId);

      if (data.stopAfter !== null && worked.length >= data.stopAfter) {
        deadline.end();
      }
    },
  });

  return { worked, result };
}

beforeAll(async () => {
  await Redis.connect();
});

afterEach(() => {
  jest.restoreAllMocks();
});

afterAll(async () => {
  if (Redis.getClient() && JOB_NAMES.length > 0) {
    await client().del(...JOB_NAMES.map(cursorKey));
  }

  await Redis.disconnect();
});

describe("JobRotation, with Valkey keeping each job's place", () => {
  test("a run stopped by its deadline is carried on by the next, from just after the last project it started", async () => {
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });
    const jobName: string = newJobName();
    const ids: Array<string> = sortedProjectIds();

    const first: { worked: Array<string>; result: JobRotationResult } =
      await runUntil({ jobName, stopAfter: 3 });

    expect(first.worked).toEqual(ids.slice(0, 3));
    expect(first.result).toEqual({
      total: 7,
      started: 3,
      failed: 0,
      stoppedAtDeadline: true,
    });
    expect(await client().get(cursorKey(jobName))).toBe(ids[2]);

    const second: { worked: Array<string>; result: JobRotationResult } =
      await runUntil({ jobName, stopAfter: 3 });

    expect(second.worked).toEqual(ids.slice(3, 6));
    expect(await client().get(cursorKey(jobName))).toBe(ids[5]);

    // Round the end and on: the last project, then the first ones again.
    const third: { worked: Array<string>; result: JobRotationResult } =
      await runUntil({ jobName, stopAfter: null });

    expect(third.worked).toEqual([ids[6], ...ids.slice(0, 6)]);
    expect(third.result.stoppedAtDeadline).toBe(false);

    // Over three runs every project was reached, the first ones twice.
    expect(
      new Set([...first.worked, ...second.worked, ...third.worked]).size,
    ).toBe(7);
  });

  test("the place runs out on its own, long after any job's next run", async () => {
    const jobName: string = newJobName();

    await runUntil({ jobName, stopAfter: null });

    const ttl: number = await client().ttl(cursorKey(jobName));

    expect(ttl).toBeGreaterThan(JOB_ROTATION_CURSOR_TTL_SECONDS - 60);
    expect(ttl).toBeLessThanOrEqual(JOB_ROTATION_CURSOR_TTL_SECONDS);
    expect(JOB_ROTATION_CURSOR_TTL_SECONDS).toBeGreaterThan(7 * 24 * 60 * 60);
  });

  test("a place that ran out, or was flushed, starts the job from the top", async () => {
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });
    const jobName: string = newJobName();

    await runUntil({ jobName, stopAfter: 4 });
    await client().del(cursorKey(jobName));

    const next: { worked: Array<string>; result: JobRotationResult } =
      await runUntil({ jobName, stopAfter: null });

    expect(next.worked).toEqual(sortedProjectIds());
  });

  test("each job keeps a place of its own", async () => {
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });
    const one: string = newJobName();
    const other: string = newJobName();
    const ids: Array<string> = sortedProjectIds();

    await runUntil({ jobName: one, stopAfter: 2 });
    await runUntil({ jobName: other, stopAfter: 5 });

    expect(await client().get(cursorKey(one))).toBe(ids[1]);
    expect(await client().get(cursorKey(other))).toBe(ids[4]);

    const next: { worked: Array<string>; result: JobRotationResult } =
      await runUntil({ jobName: one, stopAfter: 1 });

    expect(next.worked).toEqual([ids[2]]);
  });

  test("projects added or removed between runs: the next run starts at the first one after the place", async () => {
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined;
    });
    const jobName: string = newJobName();
    const ids: Array<string> = sortedProjectIds();

    await runUntil({ jobName, stopAfter: 3 });

    // The project the run stopped at is gone, and one before it is new.
    const now: Array<string> = PROJECT_IDS.filter((id: string): boolean => {
      return id !== ids[2];
    }).concat(["0f6b1a3e-0000-4000-8000-000000000000"]);
    const worked: Array<string> = [];

    await JobRotation.forEach({
      jobName,
      items: now,
      getKey: identity,
      work: async (projectId: string): Promise<void> => {
        worked.push(projectId);
      },
    });

    expect(worked).toEqual([
      ids[3],
      ids[4],
      ids[5],
      ids[6],
      "0f6b1a3e-0000-4000-8000-000000000000",
      ids[0],
      ids[1],
    ]);
  });
});
