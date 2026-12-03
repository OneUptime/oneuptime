import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * Project.paymentProviderActiveMonitorsCount: the active monitor count last
 * written to the project's payment provider. The daily usage report visits
 * only the projects with something to report (ee MeteredReportVisits,
 * #12340); one the provider may still bill monitors for is one of them, so
 * that 0 is written once the last monitor went, if the write made as it
 * went failed.
 *
 * Nullable with no default, and nothing is backfilled: until the next
 * write, a project counts as having been told nothing. Adding a nullable
 * column with no default rewrites nothing.
 */
export class AddProjectPaymentProviderActiveMonitorsCount1809188620000
  implements MigrationInterface
{
  public name: string =
    "AddProjectPaymentProviderActiveMonitorsCount1809188620000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "paymentProviderActiveMonitorsCount" integer`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "paymentProviderActiveMonitorsCount"`,
    );
  }
}
