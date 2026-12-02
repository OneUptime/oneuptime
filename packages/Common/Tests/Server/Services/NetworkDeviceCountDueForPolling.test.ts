import NetworkDeviceService, {
  PENDING_NETWORK_DEVICE_POLL_COUNT_CAP,
  Service as NetworkDeviceServiceClass,
} from "../../../Server/Services/NetworkDeviceService";
import { PENDING_MONITOR_PROBE_COUNT_CAP } from "../../../Server/Services/MonitorProbeService";
import { SubscriptionStatusUtil } from "../../../Types/Billing/SubscriptionStatus";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Mock } from "jest-mock";

/*
 * Behavioral and SQL-contract tests for NetworkDeviceService.countDevicesDueForPolling
 * (OneUptime issue #11921).
 *
 * KEDA scales probe replicas from /monitor/pending-count and /metrics/queue-size.
 * Counting due network devices alongside due classic monitors ensures probes
 * managing tens of thousands of network devices scale out when polling falls behind,
 * using the existing (probeId, nextPollAt) index range scan bounded by LIMIT.
 */

type QuerySpy = Mock<(sql: string, params: Array<unknown>) => Promise<unknown>>;

function mockRepositoryQuery(
  service: NetworkDeviceServiceClass,
  implementation: (sql: string, params: Array<unknown>) => Promise<unknown>,
): QuerySpy {
  const querySpy: QuerySpy = jest.fn(implementation);

  jest.spyOn(service, "getRepository").mockReturnValue({
    manager: {
      query: querySpy,
    },
  } as never);

  return querySpy;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("NetworkDeviceService.countDevicesDueForPolling", () => {
  const PROBE_ID: ObjectID = new ObjectID(
    "11111111-1111-4111-8111-111111111111",
  );
  const DUE_AT: Date = new Date("2026-12-01T12:00:00.000Z");

  test("caps at PENDING_NETWORK_DEVICE_POLL_COUNT_CAP, matching PENDING_MONITOR_PROBE_COUNT_CAP", () => {
    expect(PENDING_NETWORK_DEVICE_POLL_COUNT_CAP).toBe(10000);
    expect(PENDING_NETWORK_DEVICE_POLL_COUNT_CAP).toBe(
      PENDING_MONITOR_PROBE_COUNT_CAP,
    );
  });

  test("queries the (probeId, nextPollAt) range with claimDevicesForPolling's own pollable predicates and LIMIT cap", async () => {
    const querySpy: QuerySpy = mockRepositoryQuery(
      NetworkDeviceService,
      async (): Promise<Array<{ count: number }>> => {
        return [{ count: 42 }];
      },
    );

    const count: number = await NetworkDeviceService.countDevicesDueForPolling({
      probeId: PROBE_ID,
      dueAt: DUE_AT,
    });

    expect(count).toBe(42);
    expect(querySpy).toHaveBeenCalledTimes(1);

    const [sql, params] = querySpy.mock.calls[0]!;

    expect(sql).toContain('FROM "NetworkDevice" nd');
    expect(sql).toContain('INNER JOIN "Project" p ON nd."projectId" = p."_id"');
    expect(sql).toContain('INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"');
    expect(sql).toContain('WHERE nd."probeId" = $1');
    expect(sql).toContain('AND nd."nextPollAt" <= $2');
    expect(sql).toContain("LIMIT $3");
    // Must not lock rows or mutate nextPollAt during a metrics read.
    expect(sql).not.toMatch(/FOR\s+(?:NO\s+KEY\s+)?UPDATE/i);
    expect(sql).not.toMatch(/\bUPDATE\b/i);
    // Uses claimDevicesForPolling's exact pollable predicates.
    expect(sql).toContain('nd."isPollingEnabled" = true');
    expect(sql).toContain('nd."deletedAt" IS NULL');

    expect(params).toEqual([
      PROBE_ID.toString(),
      DUE_AT,
      PENDING_NETWORK_DEVICE_POLL_COUNT_CAP,
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
    ]);
  });

  test("honors a caller-provided lower limit and clamps limits above the global cap", async () => {
    const querySpy: QuerySpy = mockRepositoryQuery(
      NetworkDeviceService,
      async (): Promise<Array<{ count: number }>> => {
        return [{ count: 120 }];
      },
    );

    await NetworkDeviceService.countDevicesDueForPolling({
      probeId: PROBE_ID,
      dueAt: DUE_AT,
      limit: 250,
    });

    expect(querySpy.mock.calls[0]![1][2]).toBe(250);

    await NetworkDeviceService.countDevicesDueForPolling({
      probeId: PROBE_ID,
      dueAt: DUE_AT,
      limit: PENDING_NETWORK_DEVICE_POLL_COUNT_CAP * 5,
    });

    expect(querySpy.mock.calls[1]![1][2]).toBe(
      PENDING_NETWORK_DEVICE_POLL_COUNT_CAP,
    );

    // Fractional limits are floored to an integer before binding to Postgres LIMIT.
    await NetworkDeviceService.countDevicesDueForPolling({
      probeId: PROBE_ID,
      dueAt: DUE_AT,
      limit: 19.9,
    });

    expect(querySpy.mock.calls[2]![1][2]).toBe(19);
  });

  test.each([0, -1, -500, 0.4])(
    "returns 0 without querying Postgres when limit is %d",
    async (limit: number) => {
      const querySpy: QuerySpy = mockRepositoryQuery(
        NetworkDeviceService,
        async (): Promise<Array<{ count: number }>> => {
          return [{ count: 99 }];
        },
      );

      const count: number =
        await NetworkDeviceService.countDevicesDueForPolling({
          probeId: PROBE_ID,
          dueAt: DUE_AT,
          limit: limit,
        });

      expect(count).toBe(0);
      expect(querySpy).not.toHaveBeenCalled();
    },
  );

  test.each([
    { label: "empty result array", rows: [] },
    { label: "non-array result", rows: null },
    { label: "missing count field", rows: [{}] },
    { label: "stringified integer count", rows: [{ count: "18" }] },
  ])(
    "handles Postgres driver return shape safely ($label)",
    async (testCase: { label: string; rows: unknown }) => {
      mockRepositoryQuery(NetworkDeviceService, async (): Promise<unknown> => {
        return testCase.rows;
      });

      const count: number =
        await NetworkDeviceService.countDevicesDueForPolling({
          probeId: PROBE_ID,
          dueAt: DUE_AT,
        });

      if (testCase.label === "stringified integer count") {
        expect(count).toBe(18);
      } else {
        expect(count).toBe(0);
      }
    },
  );
});
