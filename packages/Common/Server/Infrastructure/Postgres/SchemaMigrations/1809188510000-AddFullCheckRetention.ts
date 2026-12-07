import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * How long a self-hosted server's incidents, alerts and monitor status
 * changes keep the check behind them in full (issue #12203, Types/Retention/
 * StoredCheckRetention). The default fills the one GlobalConfig row of a
 * server that is upgraded too, so the hourly Monitor:TrimAgedStoredChecks
 * trims the checks older than 90 days to their summary, unless its master
 * admin picks otherwise.
 */
export class AddFullCheckRetention1809188510000 implements MigrationInterface {
  public name: string = "AddFullCheckRetention1809188510000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "fullCheckRetentionInDays" integer DEFAULT '90'`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "fullCheckRetentionInDays"`,
    );
  }
}
