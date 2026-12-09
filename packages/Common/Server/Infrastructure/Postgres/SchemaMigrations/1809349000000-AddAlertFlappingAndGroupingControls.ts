import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration (issue #13248):
 *   - AlertGroupingRule: monitorType, groupBySeriesFingerprint, flapping
 *     detection settings (enableFlappingDetection,
 *     flappingAlertCountThreshold, flappingWindowMinutes,
 *     flappingCooldownMinutes), and suppressAlertNotifications.
 *   - AlertEpisode: flapping state (isFlapping, flappingDetectedAt,
 *     flappingResolvedAt) and reopenCount.
 *
 * Every column is nullable or carries a constant default, so Postgres adds
 * each without rewriting either table. The partial index on AlertEpisode
 * ("projectId", "isFlapping") lives in its own Online DDL migration
 * (AddAlertEpisodeFlappingIndex1809349010000).
 */
export class AddAlertFlappingAndGroupingControls1809349000000
  implements MigrationInterface
{
  public name: string = "AddAlertFlappingAndGroupingControls1809349000000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" ADD "monitorType" character varying(100)`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" ADD "groupBySeriesFingerprint" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" ADD "enableFlappingDetection" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" ADD "flappingAlertCountThreshold" integer NOT NULL DEFAULT '3'`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" ADD "flappingWindowMinutes" integer NOT NULL DEFAULT '15'`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" ADD "flappingCooldownMinutes" integer NOT NULL DEFAULT '15'`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" ADD "suppressAlertNotifications" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertEpisode" ADD "isFlapping" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertEpisode" ADD "flappingDetectedAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertEpisode" ADD "flappingResolvedAt" TIMESTAMP WITH TIME ZONE`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertEpisode" ADD "reopenCount" integer NOT NULL DEFAULT '0'`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "AlertEpisode" DROP COLUMN "reopenCount"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertEpisode" DROP COLUMN "flappingResolvedAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertEpisode" DROP COLUMN "flappingDetectedAt"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertEpisode" DROP COLUMN "isFlapping"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" DROP COLUMN "suppressAlertNotifications"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" DROP COLUMN "flappingCooldownMinutes"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" DROP COLUMN "flappingWindowMinutes"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" DROP COLUMN "flappingAlertCountThreshold"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" DROP COLUMN "enableFlappingDetection"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" DROP COLUMN "groupBySeriesFingerprint"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertGroupingRule" DROP COLUMN "monitorType"`,
    );
  }
}
