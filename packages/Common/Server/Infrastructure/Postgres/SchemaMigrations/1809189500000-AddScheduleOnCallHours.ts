import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, and numbered after the
 * last registered migration.
 *
 * OnCallDutyPolicySchedule.coversOnlyActiveHours (#12654): whether a
 * schedule is meant to have somebody on call only in its layers' active
 * hours. Off for every schedule there is, which covers around the clock as
 * it did.
 *
 * And OnCallDutyPolicySchedule.rosterOffHoursUntil: while nobody is on call
 * because such a schedule is outside its on-call hours, when they begin -
 * written with the roster by its refresh, empty for every schedule until
 * then.
 *
 * A boolean with a constant default and a nullable column with none:
 * neither rewrites a row, and each holds the table's lock for an instant
 * (Docs/migrations/README.md).
 */
export class AddScheduleOnCallHours1809189500000 implements MigrationInterface {
  public name: string = "AddScheduleOnCallHours1809189500000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "OnCallDutyPolicySchedule" ADD "coversOnlyActiveHours" boolean NOT NULL DEFAULT false`,
    );
    await queryRunner.query(
      `ALTER TABLE "OnCallDutyPolicySchedule" ADD "rosterOffHoursUntil" TIMESTAMP WITH TIME ZONE`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "OnCallDutyPolicySchedule" DROP COLUMN "rosterOffHoursUntil"`,
    );
    await queryRunner.query(
      `ALTER TABLE "OnCallDutyPolicySchedule" DROP COLUMN "coversOnlyActiveHours"`,
    );
  }
}
