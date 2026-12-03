import MonitorProbeService, {
  Service as MonitorProbeServiceType,
} from "../../../Server/Services/MonitorProbeService";
import logger from "../../../Server/Utils/Logger";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import ProbeSyntheticClaimLimit, {
  PROBE_SYNTHETIC_LIMIT_APPLIED_HEADER,
} from "../../../Types/Probe/ProbeSyntheticClaimLimit";
import {
  CapturedStatement,
  captureClaimQueries,
  expectPlaceholdersMatchParameters,
  getBoundStatusList,
  normalizeSql,
} from "../TestingUtils/PastDueMonitoringClaimSql";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A CLAIM HELD TO THE PROBE'S SYNTHETIC ROOM (#12299), as the statement the
 * service sends. MonitorProbeClaimPostgres runs it on Postgres; this holds
 * what it is sent: the claim as it always was unless the probe's synthetic
 * room is below the batch, and the split read, with its two parameters,
 * when it is.
 */

const PROBE_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");

function lockingClausesOf(sql: string): number {
  return (
    normalizeSql(sql).split("FOR NO KEY UPDATE OF mp SKIP LOCKED").length - 1
  );
}

describe("MonitorProbeService.syntheticClaimLimit", () => {
  test("no limit of its own: none sent, or something that is no count", () => {
    for (const syntheticLimit of [undefined, null, "lots", Number.NaN, {}]) {
      expect(
        MonitorProbeServiceType.syntheticClaimLimit({
          syntheticLimit,
          claimLimit: 10,
        }),
      ).toBeNull();
    }
  });

  test("a room as large as the claim, or larger, changes nothing: no limit", () => {
    for (const syntheticLimit of [10, 11, 5000, Number.MAX_SAFE_INTEGER]) {
      expect(
        MonitorProbeServiceType.syntheticClaimLimit({
          syntheticLimit,
          claimLimit: 10,
        }),
      ).toBeNull();
    }
  });

  test("a room below the claim is the limit, as a whole number, at least 0", () => {
    expect(
      MonitorProbeServiceType.syntheticClaimLimit({
        syntheticLimit: 3,
        claimLimit: 10,
      }),
    ).toBe(3);
    expect(
      MonitorProbeServiceType.syntheticClaimLimit({
        syntheticLimit: 0,
        claimLimit: 10,
      }),
    ).toBe(0);
    expect(
      MonitorProbeServiceType.syntheticClaimLimit({
        syntheticLimit: 2.9,
        claimLimit: 10,
      }),
    ).toBe(2);
    expect(
      MonitorProbeServiceType.syntheticClaimLimit({
        syntheticLimit: -7,
        claimLimit: 10,
      }),
    ).toBe(0);
    expect(
      MonitorProbeServiceType.syntheticClaimLimit({
        syntheticLimit: "4",
        claimLimit: 10,
      }),
    ).toBe(4);
  });
});

describe("MonitorProbeService.getClaimableSql", () => {
  test("without a synthetic limit, one read, locked once, with no parameter beyond the claim's", () => {
    const sql: string = MonitorProbeServiceType.getClaimableSql({
      limitsSynthetic: false,
    });

    expect(lockingClausesOf(sql)).toBe(1);
    expect(sql).not.toContain("$9");
    expect(sql).not.toContain("$10");
    expect(sql).not.toContain('monitorType" <>');
    expect(normalizeSql(sql)).toMatch(/^"claimable" AS \(/);
  });

  test("with one, two reads each locking its own rows, the synthetic one stopping after a batch of any type, merged and cut to the batch in the claim's order", () => {
    const sql: string = normalizeSql(
      MonitorProbeServiceType.getClaimableSql({ limitsSynthetic: true }),
    );

    expect(lockingClausesOf(sql)).toBe(2);
    expect(sql).toContain(`AND m."monitorType" <> $10`);
    expect(sql).toContain(`WHERE f."monitorType" = $10`);
    // The read of synthetic rows looks at the first batch of any type, at most $9 of them.
    expect(sql).toMatch(
      /"firstDue" AS \( SELECT .* ORDER BY mp\."nextPingAt" ASC, mp\."lastPingAt" ASC LIMIT \$3 FOR NO KEY UPDATE OF mp SKIP LOCKED \)/,
    );
    expect(sql).toMatch(
      /"claimableSynthetic" AS \( SELECT f\.\* FROM "firstDue" f WHERE f\."monitorType" = \$10 ORDER BY f\."dueAt" ASC, f\."lastHandedOutAt" ASC LIMIT \$9 \)/,
    );
    expect(sql).toMatch(
      /"claimable" AS \( SELECT u\.\* FROM \( SELECT \* FROM "claimableOther" UNION ALL SELECT \* FROM "claimableSynthetic" \) u ORDER BY u\."dueAt" ASC, u\."lastHandedOutAt" ASC LIMIT \$3 \)$/,
    );
  });
});

describe("the claim's statement, with and without the probe's synthetic room", () => {
  beforeEach(() => {
    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function claimStatement(data: {
    limit: number;
    syntheticLimit?: number | undefined;
  }): Promise<CapturedStatement> {
    const statements: Array<CapturedStatement> = captureClaimQueries(
      MonitorProbeService as never,
      [{ _id: null, steppedOver: false }],
    );

    await MonitorProbeService.claimMonitorProbesForProbing({
      probeId: PROBE_ID,
      limit: data.limit,
      syntheticLimit: data.syntheticLimit,
    });

    return statements[0]!;
  }

  test("an older probe's claim, with no synthetic room, is the statement it always was", async () => {
    const statement: CapturedStatement = await claimStatement({ limit: 10 });

    expect(statement.parameters).toHaveLength(8);
    expect(lockingClausesOf(statement.sql)).toBe(1);
    expect(statement.sql).not.toContain("claimableOther");
    expectPlaceholdersMatchParameters(statement);
    // The probeable rule, bound once: in the rows it claims, and in its check of what it stepped over.
    expect(
      getBoundStatusList(statement, "paymentProviderSubscriptionStatus", 2),
    ).toEqual(statement.parameters[3]);
  });

  test("room for the whole batch changes nothing", async () => {
    const plain: CapturedStatement = await claimStatement({ limit: 10 });
    jest.restoreAllMocks();
    const roomy: CapturedStatement = await claimStatement({
      limit: 10,
      syntheticLimit: 10,
    });

    expect(normalizeSql(roomy.sql)).toBe(normalizeSql(plain.sql));
    expect(roomy.parameters).toHaveLength(8);
  });

  test("room for fewer: the split read, its limit and the synthetic type bound as $9 and $10", async () => {
    const statement: CapturedStatement = await claimStatement({
      limit: 10,
      syntheticLimit: 3,
    });

    expect(statement.parameters).toHaveLength(10);
    expect(statement.parameters[2]).toBe(10);
    expect(statement.parameters[8]).toBe(3);
    expect(statement.parameters[9]).toBe(MonitorType.SyntheticMonitor);
    expect(lockingClausesOf(statement.sql)).toBe(2);
    expectPlaceholdersMatchParameters(statement);
    // The same rule in both reads and in the check of what it stepped over, one list bound.
    expect(
      getBoundStatusList(statement, "paymentProviderSubscriptionStatus", 3),
    ).toEqual(statement.parameters[3]);
  });

  test("no room at all is a limit of 0, not no limit", async () => {
    const statement: CapturedStatement = await claimStatement({
      limit: 10,
      syntheticLimit: 0,
    });

    expect(statement.parameters).toHaveLength(10);
    expect(statement.parameters[8]).toBe(0);
  });
});

describe("ProbeSyntheticClaimLimit, the wire both sides read", () => {
  test("reads what a probe sent: a whole number at least 0, or none", () => {
    expect(ProbeSyntheticClaimLimit.readFromRequest(undefined)).toBeUndefined();
    expect(ProbeSyntheticClaimLimit.readFromRequest(null)).toBeUndefined();
    expect(ProbeSyntheticClaimLimit.readFromRequest("")).toBeUndefined();
    expect(ProbeSyntheticClaimLimit.readFromRequest("lots")).toBeUndefined();
    expect(ProbeSyntheticClaimLimit.readFromRequest({})).toBeUndefined();
    expect(ProbeSyntheticClaimLimit.readFromRequest(0)).toBe(0);
    expect(ProbeSyntheticClaimLimit.readFromRequest(3)).toBe(3);
    expect(ProbeSyntheticClaimLimit.readFromRequest("5")).toBe(5);
    expect(ProbeSyntheticClaimLimit.readFromRequest(2.7)).toBe(2);
    expect(ProbeSyntheticClaimLimit.readFromRequest(-1)).toBe(0);
  });

  test("the header the server answers with is what the probe reads as applied", () => {
    expect(ProbeSyntheticClaimLimit.buildAppliedHeader(4)).toEqual({
      [PROBE_SYNTHETIC_LIMIT_APPLIED_HEADER]: "4",
    });
    expect(
      ProbeSyntheticClaimLimit.wasApplied(
        ProbeSyntheticClaimLimit.buildAppliedHeader(0),
      ),
    ).toBe(true);
  });

  test("an answer without the header, or with one that is no count, is an older server's", () => {
    expect(ProbeSyntheticClaimLimit.wasApplied(undefined)).toBe(false);
    expect(ProbeSyntheticClaimLimit.wasApplied(null)).toBe(false);
    expect(ProbeSyntheticClaimLimit.wasApplied({})).toBe(false);
    expect(
      ProbeSyntheticClaimLimit.wasApplied({
        "content-type": "application/json",
      }),
    ).toBe(false);
    expect(
      ProbeSyntheticClaimLimit.wasApplied({
        [PROBE_SYNTHETIC_LIMIT_APPLIED_HEADER]: "",
      }),
    ).toBe(false);
    expect(
      ProbeSyntheticClaimLimit.wasApplied({
        [PROBE_SYNTHETIC_LIMIT_APPLIED_HEADER]: "lots",
      }),
    ).toBe(false);
  });

  test("reads the header whatever its case, and from a list of values", () => {
    expect(
      ProbeSyntheticClaimLimit.wasApplied({
        "X-OneUptime-Synthetic-Limit-Applied": "2",
      }),
    ).toBe(true);
    expect(
      ProbeSyntheticClaimLimit.wasApplied({
        [PROBE_SYNTHETIC_LIMIT_APPLIED_HEADER]: ["2", "3"],
      }),
    ).toBe(true);
  });
});
