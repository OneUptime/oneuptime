import {
  POLL_SCHEDULE_LEAD_MS,
  Service as NetworkDeviceServiceType,
} from "../../../Server/Services/NetworkDeviceService";
import { SET_ASIDE_PER_CLAIM } from "../../../Server/Utils/Probe/ClaimSetAside";
import SubscriptionStatus, {
  SubscriptionStatusUtil,
} from "../../../Types/Billing/SubscriptionStatus";
import ObjectID from "../../../Types/ObjectID";
import {
  CapturedStatement,
  SUBSCRIPTION_COLUMNS,
  SubscriptionColumn,
  captureClaimQueries,
  claimAdmitsProject,
  expectPlaceholdersMatchParameters,
  getBoundStatusList,
  normalizeSql,
} from "../TestingUtils/PastDueMonitoringClaimSql";
import { afterEach, describe, expect, test } from "@jest/globals";

/*
 * WHAT THIS FILE IS DEFENDING
 *
 * claimDevicesForPolling is the device-owned twin of
 * MonitorProbeService.claimMonitorProbesForProbing, and it carried the same
 * hand-written "active subscription" copy: active and trialing only. A
 * project whose subscription went past_due after ONE failed autopay attempt
 * (in production, an India e-mandate card debit that sat in "processing" for
 * a day and then declined) stopped having its network devices polled, while
 * Stripe was still retrying and the dashboard still called the project
 * active.
 *
 * Owner decision: past_due projects keep being monitored. Polling stops only
 * for unpaid, canceled, incomplete, incomplete_expired, expired, paused.
 * The status list is now SubscriptionStatusUtil.getActiveSubscriptionStatuses,
 * bound as a parameter.
 */

const PROBE_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");

const INACTIVE_STATUSES: Array<SubscriptionStatus> = [
  SubscriptionStatus.Unpaid,
  SubscriptionStatus.Canceled,
  SubscriptionStatus.Incomplete,
  SubscriptionStatus.IncompleteExpired,
  SubscriptionStatus.Expired,
  SubscriptionStatus.Paused,
];

const STILL_SERVED_STATUSES: Array<SubscriptionStatus | null> = [
  null,
  SubscriptionStatus.Active,
  SubscriptionStatus.Trialing,
  SubscriptionStatus.PastDue,
];

const ALL_VALUES: Array<SubscriptionStatus | null> = [
  null,
  ...Object.values(SubscriptionStatus),
];

type ProjectStatuses = {
  paymentProviderSubscriptionStatus: string | null;
  paymentProviderMeteredSubscriptionStatus: string | null;
};

/*
 * The claim holds the rule twice (#12027): in the rows it claims, and in its
 * steppedOver check for unpollable rows it passed over. Both bind the one
 * shared list, matching MonitorProbeService.
 */
const PREDICATES_IN_CLAIM: number = 2;

function admits(
  statement: CapturedStatement,
  project: ProjectStatuses,
): boolean {
  return claimAdmitsProject(statement, project, PREDICATES_IN_CLAIM);
}

/*
 * The claim is ONE statement (issue #7194): `claimedRows` is what it
 * answers, the devices it claimed.
 */
async function captureClaim(
  claimedRows: Array<Record<string, unknown>> = [],
  limit: number = 25,
): Promise<{
  statements: Array<CapturedStatement>;
  select: CapturedStatement;
  claimed: Array<ObjectID>;
}> {
  const service: NetworkDeviceServiceType = new NetworkDeviceServiceType();
  const statements: Array<CapturedStatement> = captureClaimQueries(
    service,
    claimedRows,
  );

  const claimed: Array<ObjectID> = await service.claimDevicesForPolling({
    probeId: PROBE_ID,
    limit,
  });

  expect(statements.length).toBeGreaterThanOrEqual(1);

  return { statements, select: statements[0]!, claimed };
}

describe("NetworkDeviceService.claimDevicesForPolling keeps past_due projects polled", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("the production scenario", () => {
    test("claims devices of a project whose metered subscription went past_due after a failed autopay", async () => {
      const { select } = await captureClaim();

      expect(
        admits(select, {
          paymentProviderSubscriptionStatus: SubscriptionStatus.Active,
          paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.PastDue,
        }),
      ).toBe(true);
    });

    test("claims devices of a project with both subscriptions past_due", async () => {
      const { select } = await captureClaim();

      expect(
        admits(select, {
          paymentProviderSubscriptionStatus: SubscriptionStatus.PastDue,
          paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.PastDue,
        }),
      ).toBe(true);
    });

    test("stops claiming once the subscription is canceled", async () => {
      const { select } = await captureClaim();

      expect(
        admits(select, {
          paymentProviderSubscriptionStatus: SubscriptionStatus.Canceled,
          paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.PastDue,
        }),
      ).toBe(false);
    });
  });

  describe.each(SUBSCRIPTION_COLUMNS)(
    "the %s predicate",
    (column: SubscriptionColumn) => {
      const otherColumn: SubscriptionColumn = SUBSCRIPTION_COLUMNS.find(
        (candidate: SubscriptionColumn) => {
          return candidate !== column;
        },
      )!;

      test.each(STILL_SERVED_STATUSES)(
        "admits %p when the other subscription is active",
        async (status: SubscriptionStatus | null) => {
          const { select } = await captureClaim();

          expect(
            admits(select, {
              [column]: status,
              [otherColumn]: SubscriptionStatus.Active,
            } as ProjectStatuses),
          ).toBe(true);
        },
      );

      test.each(INACTIVE_STATUSES)(
        "excludes %s even when the other subscription is active",
        async (status: SubscriptionStatus) => {
          const { select } = await captureClaim();

          expect(
            admits(select, {
              [column]: status,
              [otherColumn]: SubscriptionStatus.Active,
            } as ProjectStatuses),
          ).toBe(false);
        },
      );

      test.each(INACTIVE_STATUSES)(
        "excludes a past_due project whose other subscription is %s",
        async (status: SubscriptionStatus) => {
          const { select } = await captureClaim();

          expect(
            admits(select, {
              [column]: SubscriptionStatus.PastDue,
              [otherColumn]: status,
            } as ProjectStatuses),
          ).toBe(false);
        },
      );

      test("appears in both the claim and steppedOver check and binds the shared active list", async () => {
        const { select } = await captureClaim();

        expect(
          [...getBoundStatusList(select, column, PREDICATES_IN_CLAIM)].sort(),
        ).toEqual(
          [...SubscriptionStatusUtil.getActiveSubscriptionStatuses()].sort(),
        );
      });
    },
  );

  test("agrees with isSubscriptionActive for every combination of statuses", async () => {
    const { select } = await captureClaim();

    for (const planStatus of ALL_VALUES) {
      for (const meteredStatus of ALL_VALUES) {
        const expected: boolean =
          SubscriptionStatusUtil.isSubscriptionActive(
            planStatus || undefined,
          ) &&
          SubscriptionStatusUtil.isSubscriptionActive(
            meteredStatus || undefined,
          );

        expect({
          planStatus,
          meteredStatus,
          admitted: admits(select, {
            paymentProviderSubscriptionStatus: planStatus,
            paymentProviderMeteredSubscriptionStatus: meteredStatus,
          }),
        }).toEqual({ planStatus, meteredStatus, admitted: expected });
      }
    }
  });

  /*
   * Both claim queries must hand out the same set of projects. A device and
   * a monitor in the same past_due project being treated differently is the
   * same drift this change removes.
   */
  test("binds the same status list as the monitor claim query", async () => {
    const { select } = await captureClaim();

    expect(select.parameters[3]).toEqual(
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
    );
  });

  describe("the statement itself", () => {
    test("binds probeId, now, limit, the active statuses, the moment the next polls count from, and the set-aside cap, in that order", async () => {
      const { select } = await captureClaim([], 7);

      expect(select.parameters).toHaveLength(6);
      expect(select.parameters[0]).toBe(PROBE_ID.toString());
      expect(select.parameters[1]).toBeInstanceOf(Date);
      expect(select.parameters[2]).toBe(7);
      expect(select.parameters[3]).toEqual(
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
      );
      // Half a minute before the claim (OneUptime issues #9499 and #12300).
      expect(select.parameters[4]).toEqual(
        NetworkDeviceServiceType.getPollScheduleStart(
          select.parameters[1] as Date,
        ),
      );
      expect(
        (select.parameters[1] as Date).getTime() -
          (select.parameters[4] as Date).getTime(),
      ).toBe(POLL_SCHEDULE_LEAD_MS);
      expect(select.parameters[5]).toBe(SET_ASIDE_PER_CLAIM);
    });

    test("uses every bound parameter and no unbound placeholder", async () => {
      const { select } = await captureClaim();

      expectPlaceholdersMatchParameters(select);
    });

    test("contains no hardcoded subscription status literal", async () => {
      const { select } = await captureClaim();
      const sql: string = normalizeSql(select.sql);

      for (const status of Object.values(SubscriptionStatus)) {
        expect(sql).not.toContain(`'${status}'`);
        expect(sql).not.toContain(`"${status}"`);
      }

      expect(sql).not.toMatch(/SubscriptionStatus" IN \(/);
    });

    test("follows the shared list rather than a private copy", async () => {
      jest
        .spyOn(SubscriptionStatusUtil, "getActiveSubscriptionStatuses")
        .mockReturnValue([SubscriptionStatus.Trialing]);

      const { select } = await captureClaim();

      expect(select.parameters[3]).toEqual([SubscriptionStatus.Trialing]);
      expect(
        admits(select, {
          paymentProviderSubscriptionStatus: SubscriptionStatus.Active,
          paymentProviderMeteredSubscriptionStatus: null,
        }),
      ).toBe(false);
    });

    /*
     * Everything else the claim guards - the tenancy backstop, the
     * monitor-backed exclusion, the range-scan order, the device-only row
     * lock - must be untouched by the subscription change.
     */
    test("keeps the tenancy backstop, ordering and locking intact", async () => {
      const { select } = await captureClaim();
      const sql: string = normalizeSql(select.sql);

      expect(sql).toContain(
        'INNER JOIN "Project" p ON nd."projectId" = p."_id"',
      );
      expect(sql).toContain('INNER JOIN "Probe" pr ON nd."probeId" = pr."_id"');
      expect(sql).toContain(
        'AND (pr."isGlobalProbe" = true OR pr."projectId" = nd."projectId")',
      );
      expect(sql).toContain('WHERE nd."probeId" = $1');
      expect(sql).toContain('AND nd."nextPollAt" <= $2');
      expect(sql).toContain('AND p."deletedAt" IS NULL');
      expect(sql).toContain('ORDER BY nd."nextPollAt" ASC');
      expect(sql).toContain("LIMIT $3");
      expect(sql).toContain("FOR NO KEY UPDATE OF nd SKIP LOCKED");
    });
  });

  describe("after rows are claimed", () => {
    /*
     * The claim, then the set-aside of the due devices nothing may poll
     * (setAsideUnpollable) - which never claims anything itself.
     */
    test("returns nothing when nothing is due, and sets aside only when steppedOver is true", async () => {
      const { statements: idleStatements, claimed: idleClaimed } =
        await captureClaim([{ _id: null, steppedOver: false }]);

      expect(idleStatements).toHaveLength(1);
      expect(idleClaimed).toEqual([]);

      const { statements, claimed } = await captureClaim([
        { _id: null, steppedOver: true },
      ]);

      expect(statements).toHaveLength(2);
      expect(normalizeSql(statements[1]!.sql)).toContain('"unpollable"');
      expect(claimed).toEqual([]);
    });

    test("claims and advances the due devices in the same one statement without running set-aside when steppedOver is false", async () => {
      const firstId: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
      const secondId: string = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

      const { statements, claimed } = await captureClaim([
        { _id: firstId, steppedOver: false },
        { _id: secondId, steppedOver: false },
      ]);

      /*
       * The claim and the advance are one statement: nothing comes back to
       * Node between the two, and no set-aside runs when nothing unpollable
       * was stepped over.
       */
      expect(statements).toHaveLength(1);

      const sql: string = normalizeSql(statements[0]!.sql);

      expect(sql).toContain('UPDATE "NetworkDevice" AS device');
      expect(sql).toContain('RETURNING device."_id"');
      expect(sql).toContain(
        'SELECT c."_id", f."steppedOver" FROM "flags" f LEFT JOIN "claimed" c ON true',
      );
      expectPlaceholdersMatchParameters(statements[0]!);

      expect(
        claimed.map((id: ObjectID) => {
          return id.toString();
        }),
      ).toEqual([firstId, secondId]);
    });
  });
});
