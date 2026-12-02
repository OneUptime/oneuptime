import ActiveTelemetryProjects, {
  ACTIVE_TELEMETRY_PROJECTS_BUCKET_MS,
  ACTIVE_TELEMETRY_PROJECTS_BUCKET_TTL_SECONDS,
} from "../../../../Server/Utils/Telemetry/ActiveTelemetryProjects";
import Redis from "../../../../Server/Infrastructure/Redis";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

const PROJECT_1: string = "11111111-1111-4111-8111-111111111111";
const PROJECT_2: string = "22222222-2222-4222-8222-222222222222";
const PROJECT_3: string = "33333333-3333-4333-8333-333333333333";

interface FakePipeline {
  sadd: ReturnType<typeof jest.fn>;
  expire: ReturnType<typeof jest.fn>;
  exec: ReturnType<typeof jest.fn>;
}

describe("ActiveTelemetryProjects (#11741)", () => {
  beforeEach(() => {
    ActiveTelemetryProjects.clearMemo();
  });

  afterEach(() => {
    ActiveTelemetryProjects.clearMemo();
    jest.restoreAllMocks();
  });

  test("memoizes markActive within the same 15-minute bucket and rolls over across bucket boundaries", async () => {
    const sets: Map<string, Set<string>> = new Map();
    const pipeline: FakePipeline = {
      sadd: jest.fn((key: string, value: string) => {
        const set: Set<string> = sets.get(key) || new Set();
        set.add(value);
        sets.set(key, set);
        return pipeline;
      }),
      expire: jest.fn(() => {
        return pipeline;
      }),
      exec: jest.fn(async () => {
        return [];
      }),
    };

    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(Redis, "getClient").mockReturnValue({
      pipeline: jest.fn(() => {
        return pipeline;
      }),
      smembers: jest.fn(async (key: string) => {
        return Array.from(sets.get(key) || []);
      }),
      sunion: jest.fn(async (...keys: Array<string>) => {
        const merged: Set<string> = new Set();
        for (const k of keys) {
          for (const v of sets.get(k) || []) {
            merged.add(v);
          }
        }
        return Array.from(merged);
      }),
    } as never);

    const t0: number = ACTIVE_TELEMETRY_PROJECTS_BUCKET_MS * 1000 + 1_000;
    ActiveTelemetryProjects.markActive(new ObjectID(PROJECT_1), t0);
    ActiveTelemetryProjects.markActive(new ObjectID(PROJECT_1), t0 + 10_000);
    ActiveTelemetryProjects.markActive(new ObjectID(PROJECT_1), t0 + 20_000);

    // Flush microtasks.
    await Promise.resolve();

    expect(pipeline.sadd).toHaveBeenCalledTimes(1);
    expect(pipeline.expire).toHaveBeenCalledWith(
      ActiveTelemetryProjects.getBucketKey(1000),
      ACTIVE_TELEMETRY_PROJECTS_BUCKET_TTL_SECONDS,
    );

    // Crossing into bucket 1001 writes a fresh SADD into the next bucket key.
    const tNextBucket: number =
      ACTIVE_TELEMETRY_PROJECTS_BUCKET_MS * 1001 + 500;
    ActiveTelemetryProjects.markActive(new ObjectID(PROJECT_2), tNextBucket);
    await Promise.resolve();

    expect(pipeline.sadd).toHaveBeenCalledTimes(2);

    // Reading across both buckets unions both active projects.
    const active: Array<string> | null =
      await ActiveTelemetryProjects.getActiveProjectIds({
        startTime: new Date(t0),
        endTime: new Date(tNextBucket),
        maxProjects: 100,
      });

    expect(active?.sort()).toEqual([PROJECT_1, PROJECT_2]);
  });

  test("filters invalid UUIDs, caps at maxProjects, and returns null when Redis is disconnected or empty", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);
    jest.spyOn(Redis, "getClient").mockReturnValue(null);

    const start: Date = new Date("2026-10-20T10:00:00.000Z");
    const end: Date = new Date("2026-10-20T10:14:00.000Z");

    expect(
      await ActiveTelemetryProjects.getActiveProjectIds({
        startTime: start,
        endTime: end,
        maxProjects: 10,
      }),
    ).toBeNull();

    // Connected but empty -> null so caller safely falls back to ClickHouse.
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(Redis, "getClient").mockReturnValue({
      smembers: jest.fn(async () => {
        return [];
      }),
    } as never);

    expect(
      await ActiveTelemetryProjects.getActiveProjectIds({
        startTime: start,
        endTime: end,
        maxProjects: 10,
      }),
    ).toBeNull();

    // Connected with mixed valid/invalid members -> filters and respects maxProjects.
    jest.spyOn(Redis, "getClient").mockReturnValue({
      smembers: jest.fn(async () => {
        return ["not-a-uuid", PROJECT_1, PROJECT_2, PROJECT_3, PROJECT_1];
      }),
    } as never);

    expect(
      await ActiveTelemetryProjects.getActiveProjectIds({
        startTime: start,
        endTime: end,
        maxProjects: 2,
      }),
    ).toEqual([PROJECT_1, PROJECT_2]);
  });
});
