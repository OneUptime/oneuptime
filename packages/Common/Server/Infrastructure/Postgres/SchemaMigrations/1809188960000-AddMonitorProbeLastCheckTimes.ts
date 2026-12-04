import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * Each step's last check time and response time, kept in a probe's
 * MonitorProbe row beside its last check of each step (lastMonitoringLog,
 * 50-512 KB a step, kept compressed out of line), so the Monitors list reads
 * its Last checked and Response time without decompressing the checks
 * (#12493, MonitorProbeLastCheckTimes).
 *
 * Nullable, with no default: Postgres adds the column to the catalogue and
 * rewrites no row. No backfill: a row without it is read from its log, as
 * before, and its next result starts the column from that log.
 */
export class AddMonitorProbeLastCheckTimes1809188960000
  implements MigrationInterface
{
  public name: string = "AddMonitorProbeLastCheckTimes1809188960000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "MonitorProbe" ADD "lastCheckTimes" jsonb`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "MonitorProbe" DROP COLUMN "lastCheckTimes"`,
    );
  }
}
