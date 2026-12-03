import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Metric and trace recording rules keep the log recording rules' watermark
 * (#12159): computedUntil, the end of the last minute a rule has written,
 * written only by its worker (Workers/Jobs/Metrics/ComputeRecordingRules,
 * Traces/ComputeTraceRecordingRules). A nullable column with no default:
 * adding it rewrites no rows, and every existing rule reads null, so its
 * next run computes the newest minute, as each run did before.
 */

export class AddMetricAndTraceRecordingRuleComputedUntil1809188840000
  implements MigrationInterface
{
  public name: string =
    "AddMetricAndTraceRecordingRuleComputedUntil1809188840000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "MetricRecordingRule" ADD "computedUntil" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "TraceRecordingRule" ADD "computedUntil" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "TraceRecordingRule" DROP COLUMN "computedUntil"`,
    );
    await queryRunner.query(
      `ALTER TABLE "MetricRecordingRule" DROP COLUMN "computedUntil"`,
    );
  }
}
