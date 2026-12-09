import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * GlobalConfig.newerReleases (#12885): the releases above the version the
 * installation ran at the last update check, with the breaking changes each
 * one's notes list, for the update notice and OneUptime Health. A cache the
 * daily update check writes, empty until it next runs.
 */
export class AddNewerReleasesToGlobalConfig1809272000000
  implements MigrationInterface
{
  public name: string = "AddNewerReleasesToGlobalConfig1809272000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "newerReleases" jsonb`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "newerReleases"`,
    );
  }
}
