import OnlineDdl from "../OnlineDdl";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration with the migration
 * before it (AddHolidayCalendars1809188846390), then renumbered after it,
 * with its statements on tables that hold data handed to OnlineDdl
 * (Docs/migrations/README.md, "Indexes and foreign keys on existing
 * tables").
 *
 * The keys from a schedule layer and from the four on-call rules to the
 * holiday calendar they read (#12639): deleting a calendar leaves them on
 * every day (ON DELETE SET NULL). And the layers by their calendar, as the
 * schedules to read again are found when a calendar's holidays change.
 *
 * Made online, outside a transaction: the layers and the rules are read
 * each time something is paged, and a plain CREATE INDEX or ADD CONSTRAINT
 * would hold their writers for the whole build or check. The columns are
 * new and empty, so each key's check reads nothing to refuse.
 */
export class AddHolidayCalendarKeys1809188846391 implements MigrationInterface {
  public name: string = "AddHolidayCalendarKeys1809188846391";

  // CREATE INDEX CONCURRENTLY and VALIDATE CONSTRAINT run outside a transaction.
  public transaction: boolean = false;

  public async up(queryRunner: QueryRunner): Promise<void> {
    await OnlineDdl.createIndex(
      queryRunner,
      `CREATE INDEX "IDX_8807f069b5cc27c264dd63accf" ON "OnCallDutyPolicyScheduleLayer" ("holidayCalendarId") `,
    );
    await OnlineDdl.addForeignKey(
      queryRunner,
      `ALTER TABLE "OnCallDutyPolicyScheduleLayer" ADD CONSTRAINT "FK_8807f069b5cc27c264dd63accf9" FOREIGN KEY ("holidayCalendarId") REFERENCES "HolidayCalendar"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
    await OnlineDdl.addForeignKey(
      queryRunner,
      `ALTER TABLE "AlertOnCallRule" ADD CONSTRAINT "FK_4834ecf6060664770216a5ccd70" FOREIGN KEY ("workingHoursHolidayCalendarId") REFERENCES "HolidayCalendar"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
    await OnlineDdl.addForeignKey(
      queryRunner,
      `ALTER TABLE "AlertEpisodeOnCallRule" ADD CONSTRAINT "FK_2dfadcaaf9ff84f6152d27020a6" FOREIGN KEY ("workingHoursHolidayCalendarId") REFERENCES "HolidayCalendar"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
    await OnlineDdl.addForeignKey(
      queryRunner,
      `ALTER TABLE "IncidentOnCallRule" ADD CONSTRAINT "FK_acc77b628943c4288471bd0bde8" FOREIGN KEY ("workingHoursHolidayCalendarId") REFERENCES "HolidayCalendar"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
    await OnlineDdl.addForeignKey(
      queryRunner,
      `ALTER TABLE "IncidentEpisodeOnCallRule" ADD CONSTRAINT "FK_5fab1d98b5e84f2ea89801a280f" FOREIGN KEY ("workingHoursHolidayCalendarId") REFERENCES "HolidayCalendar"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "IncidentEpisodeOnCallRule" DROP CONSTRAINT "FK_5fab1d98b5e84f2ea89801a280f"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentOnCallRule" DROP CONSTRAINT "FK_acc77b628943c4288471bd0bde8"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertEpisodeOnCallRule" DROP CONSTRAINT "FK_2dfadcaaf9ff84f6152d27020a6"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertOnCallRule" DROP CONSTRAINT "FK_4834ecf6060664770216a5ccd70"`,
    );
    await queryRunner.query(
      `ALTER TABLE "OnCallDutyPolicyScheduleLayer" DROP CONSTRAINT "FK_8807f069b5cc27c264dd63accf9"`,
    );
    await OnlineDdl.dropIndex(
      queryRunner,
      `DROP INDEX "public"."IDX_8807f069b5cc27c264dd63accf"`,
    );
  }
}
