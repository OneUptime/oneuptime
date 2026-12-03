import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated for the model (TypeORM's migration:generate statements): the two
 * indexes of TelemetryUsageBilling the daily usage report reads before it
 * visits a page of projects (ee MeteredReportVisits, #12340). It visits only
 * the projects with something to report, and asks Postgres, for 500
 * projects at once, which have:
 *
 *   - usage staged for a day of the staging window: ("projectId",
 *     "createdAt"), as a staged row's createdAt is its day's UTC midnight.
 *     With only the ("projectId") index, Postgres read every row a project
 *     ever had to find one in the window;
 *   - usage never reported that costs something: ("projectId") WHERE
 *     "isReportedToBillingProvider" = false AND "totalCostInUSD" > 0 AND
 *     "deletedAt" IS NULL. It holds few rows, as usage is reported the day
 *     it is staged, and none where billing is off. Without it, Postgres
 *     read the whole table for every page. The Marketplace usage report
 *     reads a project's unreported rows by the same predicate.
 *
 * On 7.8 million usage rows, a page of 500 took 1.27 s and 117,000 buffers
 * without them, and 26 ms and 2,700 buffers with them.
 *
 * TelemetryUsageBilling already holds data, so both are built online
 * (Docs/migrations/README.md): CONCURRENTLY, blocking no read or write. The
 * names and definitions are the generated ones, so the drift check still
 * matches.
 */
export class AddTelemetryUsageBillingVisitIndexes1809188630000
  implements MigrationInterface
{
  public name: string = "AddTelemetryUsageBillingVisitIndexes1809188630000";

  // CREATE INDEX CONCURRENTLY runs outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_9fe2c644ac819c5fd7bc355e84" ON "TelemetryUsageBilling" ("projectId") WHERE "isReportedToBillingProvider" = false AND "totalCostInUSD" > 0 AND "deletedAt" IS NULL`,
    );
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_bb7e98a1b65948cdb60fd75232" ON "TelemetryUsageBilling" ("projectId", "createdAt") `,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_bb7e98a1b65948cdb60fd75232"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_9fe2c644ac819c5fd7bc355e84"`,
    );
  }
}
