import NetworkDeviceService, {
  Service as NetworkDeviceServiceClass,
} from "../../../Server/Services/NetworkDeviceService";
import { SubscriptionStatusUtil } from "../../../Types/Billing/SubscriptionStatus";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Mock } from "jest-mock";

/*
 * NetworkDeviceService.getDevicePollDemand (OneUptime issue #11880): how
 * many devices a probe polls, by the claim's own rule, and how many polls
 * they ask for a minute - a device polled every 5 minutes a fifth of one,
 * its interval read as the claim reads it. What a behind probe's page sizes
 * it by. The SQL contract here; NetworkDevicePollClaimPostgres runs it on
 * Postgres.
 */

type QuerySpy = Mock<(sql: string, params: Array<unknown>) => Promise<unknown>>;

function mockRepositoryQuery(
  service: NetworkDeviceServiceClass,
  rows: unknown,
): QuerySpy {
  const querySpy: QuerySpy = jest.fn(async (): Promise<unknown> => {
    return rows;
  });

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

const PROBE_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");

describe("NetworkDeviceService.getDevicePollDemand", () => {
  test("counts the probe's pollable devices and sums one poll per interval, as the claim reads the interval", async () => {
    const querySpy: QuerySpy = mockRepositoryQuery(NetworkDeviceService, [
      { deviceCount: 6000, pollsDuePerMinute: 1200 },
    ]);

    expect(
      await NetworkDeviceService.getDevicePollDemand({ probeId: PROBE_ID }),
    ).toEqual({ deviceCount: 6000, pollsDuePerMinute: 1200 });

    expect(querySpy).toHaveBeenCalledTimes(1);
    const [sql, params] = querySpy.mock.calls[0]!;

    expect(sql).toContain('COUNT(*)::int AS "deviceCount"');
    // NULL and 0 are the 5-minute default, anything under a minute is a minute.
    expect(sql).toContain(
      'SUM(1.0 / GREATEST(COALESCE(NULLIF(nd."pollingIntervalInMinutes", 0), 5), 1))',
    );
    expect(sql).toContain('FROM "NetworkDevice" nd');
    expect(sql).toContain('INNER JOIN "Project" p ON nd."projectId" = p."_id"');
    expect(sql).toContain('INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"');
    expect(sql).toContain('WHERE nd."probeId" = $1');
    // The claim's own rule for what a probe may poll.
    expect(sql).toContain('nd."isPollingEnabled" = true');
    expect(sql).toContain('nd."deletedAt" IS NULL');
    expect(sql).toContain('nd."hostname" IS NOT NULL');
    expect(sql).toContain(
      '(nd."monitoringMethod" IS NULL OR nd."monitoringMethod" <> \'Monitor\')',
    );
    expect(sql).toContain('p."isBlocked" = false');
    expect(sql).toContain("ANY($2::text[])");
    // A read: it locks nothing and moves no device's next poll.
    expect(sql).not.toMatch(/FOR\s+(?:NO\s+KEY\s+)?UPDATE/i);
    expect(sql).not.toMatch(/UPDATE\s+"NetworkDevice"/i);
    // Every device of the probe, not a page of them.
    expect(sql).not.toMatch(/\bLIMIT\b/i);

    expect(params).toEqual([
      PROBE_ID.toString(),
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
    ]);
  });

  test("reads figures Postgres hands back as text", async () => {
    mockRepositoryQuery(NetworkDeviceService, [
      { deviceCount: "37", pollsDuePerMinute: "7.4000000000000000" },
    ]);

    expect(
      await NetworkDeviceService.getDevicePollDemand({ probeId: PROBE_ID }),
    ).toEqual({ deviceCount: 37, pollsDuePerMinute: 7.4 });
  });

  test.each([
    ["no rows", []],
    ["no answer", undefined],
    ["nothing summed", [{ deviceCount: 0, pollsDuePerMinute: null }]],
    [
      "figures that are not numbers",
      [{ deviceCount: "many", pollsDuePerMinute: "lots" }],
    ],
  ])("%s is no devices and no polls", async (_what: string, rows: unknown) => {
    mockRepositoryQuery(NetworkDeviceService, rows);

    expect(
      await NetworkDeviceService.getDevicePollDemand({ probeId: PROBE_ID }),
    ).toEqual({ deviceCount: 0, pollsDuePerMinute: 0 });
  });
});
