import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renamed and
 * renumbered.
 *
 * Since when a project's Slack or Microsoft Teams connection, or a channel
 * one of its notification rules posts in, has refused OneUptime's posts,
 * and what the workspace said (#12939): nullable columns with no default,
 * which Postgres adds without rewriting the tables.
 */
export class AddWorkspaceBrokenState1809311010000
  implements MigrationInterface
{
  public name: string = "AddWorkspaceBrokenState1809311010000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "WorkspaceProjectAuthToken" ADD "brokenSince" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "WorkspaceProjectAuthToken" ADD "brokenReason" character varying(500)`,
    );
    await queryRunner.query(
      `ALTER TABLE "WorkspaceNotificationRule" ADD "brokenSince" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "WorkspaceNotificationRule" ADD "brokenReason" character varying(500)`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "WorkspaceNotificationRule" DROP COLUMN "brokenReason"`,
    );
    await queryRunner.query(
      `ALTER TABLE "WorkspaceNotificationRule" DROP COLUMN "brokenSince"`,
    );
    await queryRunner.query(
      `ALTER TABLE "WorkspaceProjectAuthToken" DROP COLUMN "brokenReason"`,
    );
    await queryRunner.query(
      `ALTER TABLE "WorkspaceProjectAuthToken" DROP COLUMN "brokenSince"`,
    );
  }
}
