import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renamed and
 * renumbered.
 *
 * What the server remembers of the Slack and Microsoft Teams apps it runs
 * with (#12944): two JSON columns on the one settings row, with no default,
 * which Postgres adds without rewriting the table.
 */
export class AddWorkspaceAppHealth1809311030000 implements MigrationInterface {
  public name: string = "AddWorkspaceAppHealth1809311030000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "slackAppHealth" jsonb`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "microsoftTeamsAppHealth" jsonb`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "microsoftTeamsAppHealth"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "slackAppHealth"`,
    );
  }
}
