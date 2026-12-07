import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * When a project's first authorized telemetry billing pass ran
 * (Project.meteredBillingStartsAt): write-once metadata on the project's
 * payment-provider customer, which the daily usage report read from the
 * provider for every product of every paying project, and once more for
 * every day it staged (#12351). PayAsYouGoBillingService keeps it here the
 * first time it reads it, and reads it from here after that.
 *
 * Nullable with no default, so this only adds the column: every project
 * starts with none, and its next report reads the provider's once and keeps
 * it. Nothing is billed differently.
 */
export class AddProjectMeteredBillingStartsAt1809188430000
  implements MigrationInterface
{
  public name: string = "AddProjectMeteredBillingStartsAt1809188430000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "meteredBillingStartsAt" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "meteredBillingStartsAt"`,
    );
  }
}
