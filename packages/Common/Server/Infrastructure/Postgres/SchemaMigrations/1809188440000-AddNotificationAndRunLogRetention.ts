import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * How long a self-hosted server keeps its notification logs and its run logs
 * (issue #12202, Types/Retention/LogRetention). The defaults fill the one
 * GlobalConfig row of a server that is upgraded too, so it starts deleting
 * notification logs older than 30 days and run logs older than 90 days with
 * the next daily purge, unless its master admin picks otherwise.
 */
export class AddNotificationAndRunLogRetention1809188440000
  implements MigrationInterface
{
  public name: string = "AddNotificationAndRunLogRetention1809188440000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "notificationLogRetentionInDays" integer DEFAULT '30'`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "runLogRetentionInDays" integer DEFAULT '90'`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "runLogRetentionInDays"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "notificationLogRetentionInDays"`,
    );
  }
}
