import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * GlobalConfig.latestReleaseChannel (#12895): the release channel the
 * stored latest release is the newest release of - release, or stable on an
 * installation that follows the stable channel. Null, the release channel's,
 * until the daily update check next runs.
 */
export class AddLatestReleaseChannelToGlobalConfig1809272010000
  implements MigrationInterface
{
  public name: string = "AddLatestReleaseChannelToGlobalConfig1809272010000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "latestReleaseChannel" character varying(100)`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "latestReleaseChannel"`,
    );
  }
}
