import { MigrationInterface, QueryRunner } from "typeorm";

export class AddTelemetryTotalBudgetsAndRetentionLimits1809188180000
  implements MigrationInterface
{
  public name: string =
    "AddTelemetryTotalBudgetsAndRetentionLimits1809188180000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "maxTelemetryRetentionInDays" integer`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "totalDailyIngestionBudgetInGB" numeric`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "totalIngestionRateLimitInMBPerSecond" numeric`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "projectLogsDailyIngestionBudgetInGB" numeric`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "projectTracesDailyIngestionBudgetInGB" numeric`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "projectMetricsDailyIngestionBudgetInGB" numeric`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "projectProfilesDailyIngestionBudgetInGB" numeric`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "projectSecurityEventsDailyIngestionBudgetInGB" numeric`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "maxTelemetryRetentionInDays" integer`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "defaultTelemetryRetentionInDays" integer`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "totalDailyIngestionBudgetInGB" numeric`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" ADD "totalIngestionRateLimitInMBPerSecond" numeric`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "totalIngestionRateLimitInMBPerSecond"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "totalDailyIngestionBudgetInGB"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "defaultTelemetryRetentionInDays"`,
    );
    await queryRunner.query(
      `ALTER TABLE "GlobalConfig" DROP COLUMN "maxTelemetryRetentionInDays"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "projectSecurityEventsDailyIngestionBudgetInGB"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "projectProfilesDailyIngestionBudgetInGB"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "projectMetricsDailyIngestionBudgetInGB"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "projectTracesDailyIngestionBudgetInGB"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "projectLogsDailyIngestionBudgetInGB"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "totalIngestionRateLimitInMBPerSecond"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "totalDailyIngestionBudgetInGB"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "maxTelemetryRetentionInDays"`,
    );
  }
}
