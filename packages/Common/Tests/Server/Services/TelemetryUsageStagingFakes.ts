import TelemetryUsageBilling from "../../../Models/DatabaseModels/TelemetryUsageBilling";
import TelemetryUsageBillingService, {
  ClaimedUsageBilling,
  STAGED_RESOURCES_OF_DAY_STATEMENT,
} from "../../../Server/Services/TelemetryUsageBillingService";
import ProjectLimitLock from "../../../Server/Utils/Database/ProjectLimitLock";
import OneUptimeDate from "../../../Types/Date";
import Decimal from "../../../Types/Decimal";
import ObjectID from "../../../Types/ObjectID";
import { EntityManager } from "typeorm";

/*
 * THE USAGE ROWS' WRITES, ANSWERED WITHOUT A DATABASE (#12373).
 *
 * Staging writes a day's rows together: in one transaction holding the
 * project's staging lock for the product (ProjectLimitLock), it reads the
 * resources the day has rows for (STAGED_RESOURCES_OF_DAY_STATEMENT) and
 * inserts the others with createMany. A report claims its rows, and gives
 * them back when the payment provider refuses it, with one statement each
 * (claimUnreportedUsageBilling, releaseClaimedUsageBilling).
 *
 * The suites that keep their usage rows in memory answer all of it from
 * there: installUsageStagingFakes runs the lock's work one holder at a
 * time per name and project, on a manager that answers the read from the
 * rows, and keeps what createMany writes; installUsageClaimFakes claims and
 * gives back rows as the two statements do. The statements themselves run
 * against Postgres in TelemetryUsageClaimPostgres.test.ts.
 *
 * Not a test file itself (jest only collects *.test.ts).
 */

// A day of one product, as the staged resources' read names it.
export interface StagedDayKey {
  projectId: string;
  productType: string;
  day: string;
}

export interface UsageStagingFakeStore {
  // The resources the day has usage rows for.
  stagedResourceIdsOf: (key: StagedDayKey) => Array<string>;
  // Keeps the rows staging wrote.
  addRows: (rows: Array<TelemetryUsageBilling>) => void;
}

export interface UsageStagingFakes {
  lock: jest.SpyInstance;
  createMany: jest.SpyInstance;
  // Every lock taken, by name and project, in order.
  locksTaken: Array<{ limitName: string; projectId: string }>;
  // Every staged resources' read, in order.
  stagedReads: Array<StagedDayKey>;
}

export function installUsageStagingFakes(
  store: UsageStagingFakeStore,
): UsageStagingFakes {
  const locksTaken: Array<{ limitName: string; projectId: string }> = [];
  const stagedReads: Array<StagedDayKey> = [];

  const manager: { query: (sql: string, params: Array<unknown>) => unknown } = {
    query: (sql: string, params: Array<unknown>): unknown => {
      if (sql !== STAGED_RESOURCES_OF_DAY_STATEMENT) {
        throw new Error(`The staging fake does not answer: ${sql}`);
      }

      const key: StagedDayKey = {
        projectId: String(params[0]),
        productType: String(params[1]),
        day: String(params[2]),
      };

      stagedReads.push(key);

      return Promise.resolve(
        store
          .stagedResourceIdsOf(key)
          .map((primaryEntityId: string): { primaryEntityId: string } => {
            return { primaryEntityId: primaryEntityId };
          }),
      );
    },
  };

  /*
   * As the advisory lock does: work under the same name and project waits
   * for the work before it to finish, and then reads what it wrote.
   */
  const lastHolderOf: Map<string, Promise<void>> = new Map();

  const lock: jest.SpyInstance = jest
    .spyOn(ProjectLimitLock, "run")
    .mockImplementation((async (data: {
      limitName: string;
      projectId: ObjectID;
      run: (manager: EntityManager) => Promise<unknown>;
    }): Promise<unknown> => {
      const key: string = `${data.limitName}:${data.projectId.toString()}`;
      const previousHolder: Promise<void> =
        lastHolderOf.get(key) || Promise.resolve();
      let release: () => void = (): void => {};
      const held: Promise<void> = new Promise<void>((resolve: () => void) => {
        release = resolve;
      });

      lastHolderOf.set(
        key,
        previousHolder.then((): Promise<void> => {
          return held;
        }),
      );

      await previousHolder;

      locksTaken.push({
        limitName: data.limitName,
        projectId: data.projectId.toString(),
      });

      try {
        return await data.run(manager as unknown as EntityManager);
      } finally {
        release();
      }
    }) as never);

  const createMany: jest.SpyInstance = jest
    .spyOn(TelemetryUsageBillingService, "createMany")
    .mockImplementation((async (args: {
      items: Array<TelemetryUsageBilling>;
    }): Promise<Array<TelemetryUsageBilling>> => {
      store.addRows(args.items);

      return args.items;
    }) as never);

  return {
    lock: lock,
    createMany: createMany,
    locksTaken: locksTaken,
    stagedReads: stagedReads,
  };
}

// What a claim reads and writes of a row kept in memory.
export interface ClaimableUsageRow {
  _id: string;
  projectId: ObjectID | string;
  isReportedToBillingProvider: boolean;
  totalCostInUSD: Decimal | number;
  reportedToBillingProviderAt?: Date | undefined;
  billingReportId?: string | undefined;
}

export interface UsageClaimFakes {
  claim: jest.SpyInstance;
  release: jest.SpyInstance;
}

function costOf(row: ClaimableUsageRow): number {
  return row.totalCostInUSD instanceof Decimal
    ? Number(row.totalCostInUSD.value)
    : Number(row.totalCostInUSD);
}

/*
 * Claims and gives back the rows `rowsOf` answers, as the two statements
 * do: a claim takes, of the ids it names, the project's rows that cost
 * something and are unreported; a release gives back the ones the report
 * holds.
 */
export function installUsageClaimFakes(
  rowsOf: () => Array<ClaimableUsageRow>,
): UsageClaimFakes {
  const claim: jest.SpyInstance = jest
    .spyOn(TelemetryUsageBillingService, "claimUnreportedUsageBilling")
    .mockImplementation((async (data: {
      projectId: ObjectID;
      ids: Array<ObjectID>;
      billingReportId: ObjectID;
    }): Promise<Array<ClaimedUsageBilling>> => {
      const ids: Set<string> = new Set(
        data.ids.map((id: ObjectID): string => {
          return id.toString();
        }),
      );
      const claimed: Array<ClaimedUsageBilling> = [];

      for (const row of rowsOf()) {
        if (
          !ids.has(row._id) ||
          row.projectId.toString() !== data.projectId.toString() ||
          row.isReportedToBillingProvider ||
          !(costOf(row) > 0)
        ) {
          continue;
        }

        row.isReportedToBillingProvider = true;
        row.reportedToBillingProviderAt = OneUptimeDate.getCurrentDate();
        row.billingReportId = data.billingReportId.toString();
        claimed.push({
          id: new ObjectID(row._id),
          totalCostInUSD: costOf(row),
        });
      }

      return claimed;
    }) as never);

  const release: jest.SpyInstance = jest
    .spyOn(TelemetryUsageBillingService, "releaseClaimedUsageBilling")
    .mockImplementation((async (data: {
      projectId: ObjectID;
      ids: Array<ObjectID>;
      billingReportId: ObjectID;
    }): Promise<number> => {
      const ids: Set<string> = new Set(
        data.ids.map((id: ObjectID): string => {
          return id.toString();
        }),
      );
      let released: number = 0;

      for (const row of rowsOf()) {
        if (
          !ids.has(row._id) ||
          row.projectId.toString() !== data.projectId.toString() ||
          row.billingReportId !== data.billingReportId.toString() ||
          !row.isReportedToBillingProvider
        ) {
          continue;
        }

        row.isReportedToBillingProvider = false;
        row.reportedToBillingProviderAt = undefined;
        row.billingReportId = undefined;
        released++;
      }

      return released;
    }) as never);

  return { claim: claim, release: release };
}
