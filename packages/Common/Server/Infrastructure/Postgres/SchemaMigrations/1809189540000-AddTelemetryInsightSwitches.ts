import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * Separates read-only telemetry insight discovery from automatic code-fix
 * pull requests across all five telemetry AI lanes (Profiles, Traces,
 * Exceptions, Logs, Metrics):
 *
 *   - Project "enableProfileInsights", "enableTraceInsights",
 *     "enableExceptionInsights", "enableMetricInsights", "enableLogInsights":
 *     on by default (DEFAULT true) for both existing and new projects so
 *     every product's AI → Insights page works out of the box without
 *     requiring repository write access or automatic pull requests.
 *   - Existing "enableAutomatic*Remediation" columns stay untouched (off by
 *     default; existing projects that already opted into automatic pull
 *     requests keep them on).
 *
 * Each column has a constant boolean default and is added without rewriting
 * any rows.
 */
export class AddTelemetryInsightSwitches1809189540000
  implements MigrationInterface
{
  public name: string = "AddTelemetryInsightSwitches1809189540000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "enableProfileInsights" boolean NOT NULL DEFAULT true`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "enableTraceInsights" boolean NOT NULL DEFAULT true`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "enableExceptionInsights" boolean NOT NULL DEFAULT true`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "enableMetricInsights" boolean NOT NULL DEFAULT true`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" ADD "enableLogInsights" boolean NOT NULL DEFAULT true`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "enableLogInsights"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "enableMetricInsights"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "enableExceptionInsights"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "enableTraceInsights"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Project" DROP COLUMN "enableProfileInsights"`,
    );
  }
}
