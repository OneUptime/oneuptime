import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * AIRun gained coveredAlertIds (#12350): the alerts of the same signal -
 * the same monitor, criteria and series - that joined an alert's
 * investigation while it was queued or running, instead of starting an
 * investigation each (Server/Utils/AI/SRE/InvestigationCoverage). The
 * statement is the one npm run generate-postgres-migration writes for a
 * nullable JSON column of the model, as it wrote carriedAlertIds's
 * (AddCarriedRecordsToCodeWork).
 *
 * Nullable jsonb with no default: adding it rewrites no row and takes the
 * table's lock only for the instant the catalog changes. It is in no
 * index: it is read and written on one run's row at a time, by its id.
 */
export class AddCoveredAlertsToInvestigations1809188560000
  implements MigrationInterface
{
  public name: string = "AddCoveredAlertsToInvestigations1809188560000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(`ALTER TABLE "AIRun" ADD "coveredAlertIds" jsonb`);
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "AIRun" DROP COLUMN "coveredAlertIds"`,
    );
  }
}
