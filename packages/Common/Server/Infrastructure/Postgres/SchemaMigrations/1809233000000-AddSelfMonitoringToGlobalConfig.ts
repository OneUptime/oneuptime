import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renamed and
 * renumbered.
 *
 * Whether this OneUptime monitors itself (#12833): Admin Dashboard >
 * Settings > Monitor This OneUptime's settings, a JSON column on the one
 * settings row, with no default, which Postgres adds without rewriting the
 * table. Null reads as off.
 */
export class AddSelfMonitoringToGlobalConfig1809233000000
  implements MigrationInterface
{
  public name: string = "AddSelfMonitoringToGlobalConfig1809233000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "selfMonitoring" jsonb`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "selfMonitoring"`,
    );
  }
}
