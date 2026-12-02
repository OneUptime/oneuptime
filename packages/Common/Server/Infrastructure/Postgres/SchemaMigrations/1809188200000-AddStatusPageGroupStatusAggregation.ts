import { MigrationInterface, QueryRunner } from "typeorm";

export class AddStatusPageGroupStatusAggregation1809188200000
  implements MigrationInterface
{
  public name = "AddStatusPageGroupStatusAggregation1809188200000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "StatusPageGroup" ADD "statusAggregation" character varying DEFAULT 'Worst Status'`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageGroup" ADD "offlineThresholdPercent" integer DEFAULT '50'`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "StatusPageGroup" DROP COLUMN "offlineThresholdPercent"`,
    );
    await queryRunner.query(
      `ALTER TABLE "StatusPageGroup" DROP COLUMN "statusAggregation"`,
    );
  }
}
