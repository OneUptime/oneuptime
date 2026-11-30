import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration.
 *
 * "Monitor" gains "cronJobRunState": what a Cron Job monitor knows about its
 * job's latest run - when it started and finished, how it ended, its exit
 * code and how long it took (Types/Monitor/CronJobMonitor/CronJobRunState).
 * A nullable column with no default: adding it does not rewrite the table,
 * and it stays empty on every monitor that is not a Cron Job.
 */
export class AddMonitorCronJobRunState1809188420010
  implements MigrationInterface
{
  public name: string = "AddMonitorCronJobRunState1809188420010";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Monitor" ADD "cronJobRunState" jsonb`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Monitor" DROP COLUMN "cronJobRunState"`,
    );
  }
}
