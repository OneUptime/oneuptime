import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * TelemetryUsageBilling.billingReportId: the usage report a row was claimed
 * for. The daily usage report now claims a report's rows in one statement
 * before it writes the usage record to the payment provider, with this id as
 * the record's idempotency key, and clears the claim again if the provider
 * refuses the write. It used to write first and mark the rows one by one, so
 * a crash or a deploy between the two charged the same rows again the next
 * day (#12373).
 *
 * Nullable with no default, and nothing is backfilled: the rows reported
 * before it keep none. Adding a nullable column with no default rewrites
 * nothing.
 */
export class AddTelemetryUsageBillingReportId1809188540000
  implements MigrationInterface
{
  public name: string = "AddTelemetryUsageBillingReportId1809188540000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "TelemetryUsageBilling" ADD "billingReportId" uuid`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "TelemetryUsageBilling" DROP COLUMN "billingReportId"`,
    );
  }
}
