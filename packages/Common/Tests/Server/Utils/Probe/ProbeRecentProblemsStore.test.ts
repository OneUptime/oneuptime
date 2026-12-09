import ProbeRecentProblemsStore, {
  PROBE_RECENT_PROBLEMS_KEY_PREFIX,
} from "../../../../Server/Utils/Probe/ProbeRecentProblemsStore";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  MAX_PROBE_RECENT_PROBLEMS_REPLICAS,
  PROBE_RECENT_PROBLEMS_TTL_SECONDS,
  ProbeRecentProblems,
  ProbeStallPhase,
} from "../../../../Types/Probe/ProbeRecentProblems";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

/*
 * WHAT WENT WRONG ON A PROBE, KEPT IN VALKEY FOR ITS PAGE (#12964).
 *
 * Each replica's report is kept in the probe's hash, under the replica, for
 * 24 hours: never in Postgres. What a replica sends is added to what it
 * sent before, redacted again as a log line is; a replica not heard from in
 * 24 hours is left out; a probe keeps at most
 * MAX_PROBE_RECENT_PROBLEMS_REPLICAS replicas. Valkey that cannot be
 * reached keeps nothing and answers none, and never throws.
 */

const mockHashes: Map<string, Record<string, string>> = new Map();
const mockExpiries: Map<string, number> = new Map();
let mockConnected: boolean = true;

jest.mock("../../../../Server/Infrastructure/Redis", () => {
  const client: Record<string, unknown> = {
    hget: async (key: string, field: string) => {
      return mockHashes.get(key)?.[field] ?? null;
    },
    hset: async (key: string, field: string, value: string) => {
      mockHashes.set(key, { ...(mockHashes.get(key) || {}), [field]: value });
      return 1;
    },
    expire: async (key: string, seconds: number) => {
      mockExpiries.set(key, seconds);
      return 1;
    },
    hlen: async (key: string) => {
      return Object.keys(mockHashes.get(key) || {}).length;
    },
    hgetall: async (key: string) => {
      return { ...(mockHashes.get(key) || {}) };
    },
    hdel: async (key: string, ...fields: Array<string>) => {
      const hash: Record<string, string> = { ...(mockHashes.get(key) || {}) };

      for (const field of fields) {
        delete hash[field];
      }

      mockHashes.set(key, hash);
      return fields.length;
    },
  };

  return {
    __esModule: true,
    default: {
      getClient: () => {
        return client;
      },
      isConnected: () => {
        return mockConnected;
      },
    },
  };
});

jest.mock("../../../../Server/Utils/Logger", () => {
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

const PROBE_ID: ObjectID = new ObjectID("7A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D");
const NOW: Date = new Date("2026-12-04T10:13:00.000Z");
const HOUR: number = 60 * 60 * 1000;

function report(overrides: JSONObject = {}): JSONObject {
  return {
    instanceId: "office-probe-0",
    hostname: "office-probe-0",
    startupSettings: null,
    lines: [],
    disconnections: [
      {
        from: "2026-12-04T10:02:00.000Z",
        to: "2026-12-04T10:12:00.000Z",
        failedRequestCount: 14,
        stalledAt: "TcpConnect",
        error: "timeout of 45000ms exceeded",
        selfTest: null,
      },
    ],
    ...overrides,
  };
}

beforeEach(() => {
  mockHashes.clear();
  mockExpiries.clear();
  mockConnected = true;
});

describe("ProbeRecentProblemsStore", () => {
  test("keeps a replica's report in its probe's hash, for 24 hours, and reads it back", async () => {
    expect(
      await ProbeRecentProblemsStore.record({
        probeId: PROBE_ID,
        report: report(),
        now: NOW,
      }),
    ).toBe(true);

    const key: string = `${PROBE_RECENT_PROBLEMS_KEY_PREFIX}7a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d`;

    expect(Object.keys(mockHashes.get(key) || {})).toEqual(["office-probe-0"]);
    expect(mockExpiries.get(key)).toBe(PROBE_RECENT_PROBLEMS_TTL_SECONDS);

    const problems: ProbeRecentProblems = await ProbeRecentProblemsStore.read(
      PROBE_ID.toString().toLowerCase(),
      NOW,
    );

    expect(problems.replicas).toHaveLength(1);
    expect(problems.replicas[0]!.receivedAt).toBe(NOW.toISOString());
    expect(problems.replicas[0]!.disconnections[0]!.stalledAt).toBe(
      ProbeStallPhase.TcpConnect,
    );
  });

  test("adds a replica's next report to what it kept", async () => {
    await ProbeRecentProblemsStore.record({
      probeId: PROBE_ID,
      report: report({ startupSettings: '{\n  "host": "office"\n}' }),
      now: NOW,
    });
    await ProbeRecentProblemsStore.record({
      probeId: PROBE_ID,
      report: report({
        disconnections: [],
        lines: [
          {
            time: "2026-12-04T10:13:10.000Z",
            level: "WARN",
            message: "Slow request to the OneUptime server",
          },
        ],
      }),
      now: new Date(NOW.getTime() + 60 * 1000),
    });

    const problems: ProbeRecentProblems = await ProbeRecentProblemsStore.read(
      PROBE_ID,
      NOW,
    );

    expect(problems.replicas[0]!.disconnections).toHaveLength(1);
    expect(problems.replicas[0]!.lines).toHaveLength(1);
    expect(problems.replicas[0]!.startupSettings).toBe(
      '{\n  "host": "office"\n}',
    );
  });

  test("redacts every text again, as a log line is: a probe of another make may not have", async () => {
    await ProbeRecentProblemsStore.record({
      probeId: PROBE_ID,
      report: report({
        startupSettings:
          '{\n  "httpsProxyUrl": "http://probe:hunter2-proxy-pass@proxy.internal:3128"\n}',
        lines: [
          {
            time: "2026-12-04T10:13:10.000Z",
            level: "ERROR",
            message:
              'Registering failed: {"probeKey":"pk_live_0123456789abcdef"}',
          },
        ],
      }),
      now: NOW,
    });

    const kept: string = JSON.stringify(
      mockHashes.get(ProbeRecentProblemsStore.keyFor(PROBE_ID)),
    );

    expect(kept).not.toContain("hunter2-proxy-pass");
    expect(kept).not.toContain("pk_live_0123456789abcdef");
  });

  test("keeps nothing for a report with nothing in it, or not of its shape", async () => {
    expect(
      await ProbeRecentProblemsStore.record({
        probeId: PROBE_ID,
        report: report({ disconnections: [] }),
        now: NOW,
      }),
    ).toBe(false);
    expect(
      await ProbeRecentProblemsStore.record({
        probeId: PROBE_ID,
        report: { hostname: "no replica id" },
        now: NOW,
      }),
    ).toBe(false);
    expect(mockHashes.size).toBe(0);
  });

  test("leaves out a replica not heard from in 24 hours", async () => {
    await ProbeRecentProblemsStore.record({
      probeId: PROBE_ID,
      report: report(),
      now: NOW,
    });

    expect(
      (
        await ProbeRecentProblemsStore.read(
          PROBE_ID,
          new Date(NOW.getTime() + 25 * HOUR),
        )
      ).replicas,
    ).toEqual([]);
  });

  test("keeps at most the replicas it may, dropping the ones heard from longest ago", async () => {
    for (let i: number = 0; i < MAX_PROBE_RECENT_PROBLEMS_REPLICAS + 2; i++) {
      await ProbeRecentProblemsStore.record({
        probeId: PROBE_ID,
        report: report({
          instanceId: `replica-${i}`,
          hostname: `replica-${i}`,
        }),
        now: new Date(NOW.getTime() + i * 1000),
      });
    }

    const fields: Array<string> = Object.keys(
      mockHashes.get(ProbeRecentProblemsStore.keyFor(PROBE_ID)) || {},
    );

    expect(fields).toHaveLength(MAX_PROBE_RECENT_PROBLEMS_REPLICAS);
    expect(fields).not.toContain("replica-0");
    expect(fields).not.toContain("replica-1");
    expect(fields).toContain(
      `replica-${MAX_PROBE_RECENT_PROBLEMS_REPLICAS + 1}`,
    );

    const problems: ProbeRecentProblems = await ProbeRecentProblemsStore.read(
      PROBE_ID,
      new Date(NOW.getTime() + HOUR),
    );

    // The replica heard from last first.
    expect(problems.replicas[0]!.instanceId).toBe(
      `replica-${MAX_PROBE_RECENT_PROBLEMS_REPLICAS + 1}`,
    );
  });

  test("Valkey that cannot be reached keeps nothing and answers none", async () => {
    mockConnected = false;

    expect(
      await ProbeRecentProblemsStore.record({
        probeId: PROBE_ID,
        report: report(),
        now: NOW,
      }),
    ).toBe(false);
    expect(await ProbeRecentProblemsStore.read(PROBE_ID, NOW)).toEqual({
      replicas: [],
    });
  });
});
