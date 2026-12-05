jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

import DataStoreService from "../../../Server/Services/DataStoreService";
import { DATA_OBSERVABILITY_KINDS } from "../../../Server/Utils/DataObservability/DataObservabilityEngines";
import {
  getNextTableHealthCollectionDueAt,
  getTableHealthCollectableSql,
} from "../../../Server/Utils/DataObservability/DataObservabilityProbeClaim";
import {
  getContentScannableSql,
  getNextContentScanDueAt,
} from "../../../Server/Utils/DataSecurity/DataSecurityProbeClaim";
import {
  PROBE_SCANNABLE_KINDS,
  getProbeClaimableKinds,
} from "../../../Server/Utils/DataSecurity/DataSecurityProbeScan";
import { NEXT_DUE_ROWS_READ } from "../../../Server/Utils/Probe/ClaimNextDue";
import { SubscriptionStatusUtil } from "../../../Types/Billing/SubscriptionStatus";
import {
  DataStoreKind,
  DataStoreProvider,
} from "../../../Types/DataSecurity/DataStoreKind";
import ObjectID from "../../../Types/ObjectID";
import {
  CapturedStatement,
  captureClaimQueries,
  expectPlaceholdersMatchParameters,
  normalizeSql,
} from "../TestingUtils/PastDueMonitoringClaimSql";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * WHEN A PROBE'S NEXT DATA STORE COMES DUE (OneUptime issue #12511).
 *
 * A probe's Data Security and Data Observability polls that found nothing
 * now tell it when its next store comes due, as its other claims do, so an
 * idle probe asks then, not at its five-minute fallback poll. Each read is
 * one statement, by the claim's OWN rule - so a store nothing may read
 * (scanning off, archived, a kind the probe cannot read, a project not
 * served) never wakes the probe, and one it may is never missed - of the
 * stores this probe scans, from the time the poll started.
 *
 * DataStoreProbeClaimPostgres runs the reads against Postgres.
 */

const PROBE_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");

interface NextDueRead {
  name: string;
  read: (data: { probeId: ObjectID; after: Date }) => Promise<Date | null>;
  dueColumn: string;
  // The claim's rule, as the read binds it.
  rule: string;
  kinds: ReadonlyArray<DataStoreKind>;
}

const READS: Array<NextDueRead> = [
  {
    name: "content scan",
    read: getNextContentScanDueAt,
    dueColumn: "nextContentScanAt",
    rule: getContentScannableSql({
      providerParameter: "$4",
      kindsParameter: "$5",
      statusesParameter: "$6",
    }),
    kinds: PROBE_SCANNABLE_KINDS,
  },
  {
    name: "table health collection",
    read: getNextTableHealthCollectionDueAt,
    dueColumn: "nextTableHealthCollectionAt",
    rule: getTableHealthCollectableSql({
      providerParameter: "$4",
      kindsParameter: "$5",
      statusesParameter: "$6",
    }),
    kinds: DATA_OBSERVABILITY_KINDS,
  },
];

describe.each(READS)(
  "when a probe's next store comes due for its $name",
  (read: NextDueRead) => {
    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("is one statement, of this probe's stores, by the claim's own rule, in due order", async () => {
      const statements: Array<CapturedStatement> = captureClaimQueries(
        DataStoreService,
        [],
      );

      await read.read({ probeId: PROBE_ID, after: new Date() });

      expect(statements).toHaveLength(1);
      const sql: string = normalizeSql(statements[0]!.sql);
      expect(sql).toContain(`WHERE ds."scanProbeId" = $1`);
      expect(sql).toContain(normalizeSql(read.rule));
      expect(sql).toContain(`ORDER BY ds."${read.dueColumn}" ASC`);
      expect(sql).toContain(`ds."${read.dueColumn}" > $2`);
      expect(sql).toContain("LIMIT $3");
      // A read, never a write or a lock.
      expect(sql).not.toMatch(/\bUPDATE\b|\bFOR (NO KEY )?UPDATE\b/);
      expectPlaceholdersMatchParameters(statements[0]!);
    });

    test("binds the probe, the time the poll started, the read bound, then the rule's own: self-managed stores, the kinds it reads, the active subscriptions", async () => {
      const statements: Array<CapturedStatement> = captureClaimQueries(
        DataStoreService,
        [],
      );
      const after: Date = new Date("2026-12-03T10:00:00.000Z");

      await read.read({ probeId: PROBE_ID, after: after });

      expect(statements[0]!.parameters).toEqual([
        PROBE_ID.toString(),
        after,
        NEXT_DUE_ROWS_READ,
        DataStoreProvider.SelfManaged,
        [...read.kinds],
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
      ]);
    });

    test("answers the due time read, as a date; none when there is none", async () => {
      const due: Date = new Date("2026-12-03T10:05:00.000Z");

      captureClaimQueries(DataStoreService, [{ nextDueAt: due.toISOString() }]);
      expect(await read.read({ probeId: PROBE_ID, after: new Date() })).toEqual(
        due,
      );

      jest.restoreAllMocks();
      captureClaimQueries(DataStoreService, [{ nextDueAt: null }]);
      expect(
        await read.read({ probeId: PROBE_ID, after: new Date() }),
      ).toBeNull();

      jest.restoreAllMocks();
      captureClaimQueries(DataStoreService, []);
      expect(
        await read.read({ probeId: PROBE_ID, after: new Date() }),
      ).toBeNull();
    });
  },
);

describe("when a probe's next store comes due for its content scan, for the kinds it may be handed", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("binds the kinds the poll's claim was given: a probe that reads no search cluster is not woken for one", async () => {
    const statements: Array<CapturedStatement> = captureClaimQueries(
      DataStoreService,
      [],
    );
    const kinds: ReadonlyArray<DataStoreKind> = getProbeClaimableKinds({
      readsSearchClusters: false,
    });
    expect(kinds.length).toBeLessThan(PROBE_SCANNABLE_KINDS.length);

    await getNextContentScanDueAt({
      probeId: PROBE_ID,
      after: new Date(),
      kinds: kinds,
    });

    expect(statements[0]!.parameters[4]).toEqual([...kinds]);
  });
});
