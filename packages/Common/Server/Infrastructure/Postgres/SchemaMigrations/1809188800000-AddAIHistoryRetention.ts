import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * How long a self-hosted server keeps OneUptime AI's history (issue #12205,
 * Types/Retention/LogRetention): its Code tasks, investigations and chats.
 * The default fills the one GlobalConfig row of a server that is upgraded
 * too, so it starts deleting AI history older than 90 days with the next
 * daily purge, unless its master admin picks otherwise.
 */
export class AddAIHistoryRetention1809188800000 implements MigrationInterface {
  public name: string = "AddAIHistoryRetention1809188800000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "aiHistoryRetentionInDays" integer DEFAULT '90'`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "aiHistoryRetentionInDays"`,
    );
  }
}
