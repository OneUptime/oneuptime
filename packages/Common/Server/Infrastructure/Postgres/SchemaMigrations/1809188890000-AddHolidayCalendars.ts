import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * Generated with npm run generate-postgres-migration, then renumbered after
 * the last registered migration; the index and the keys the same model
 * change declares on tables that hold data are made online by the next
 * migration (AddHolidayCalendarKeys1809188900000).
 *
 * Holiday calendars (#12639): a project's holidays, kept once
 * ("HolidayCalendar", its days in "Holiday"), for every schedule layer that
 * is off on them ("OnCallDutyPolicyScheduleLayer"."holidayCalendarId") and
 * every on-call rule whose working hours leave them out
 * ("workingHoursHolidayCalendarId" on the four rules), where each person
 * needed an override for each holiday.
 *
 * The tables are new, so they are empty when their keys and indexes are
 * made. The five columns are nullable, with no default: Postgres rewrites no
 * row, and every layer and rule stays on every day, as before.
 */
export class AddHolidayCalendars1809188890000 implements MigrationInterface {
  public name: string = "AddHolidayCalendars1809188890000";

  public async up(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `CREATE TABLE "HolidayCalendar" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "projectId" uuid NOT NULL, "name" character varying(100) NOT NULL, "description" character varying(500), "calendarUrl" text, "calendarHost" character varying(100), "lastReadAt" TIMESTAMP WITH TIME ZONE, "lastReadAttemptAt" TIMESTAMP WITH TIME ZONE, "lastReadError" character varying(100), "lastReadHttpStatus" integer, "nextReadAt" TIMESTAMP WITH TIME ZONE, "contentDigest" character varying(100), "createdByUserId" uuid, CONSTRAINT "PK_6df469fe1246a78cf68f8f8eac0" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_6a1b9447b5a3f169c5f8b8d846" ON "HolidayCalendar" ("nextReadAt") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e05e8b13965543b68eaa818b3a" ON "HolidayCalendar" ("projectId", "name") `,
    );
    await queryRunner.query(
      `CREATE TABLE "Holiday" ("_id" uuid NOT NULL DEFAULT uuid_generate_v4(), "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(), "deletedAt" TIMESTAMP WITH TIME ZONE, "version" integer NOT NULL, "createdByActorType" character varying(100), "createdByActorId" uuid, "lastModifiedAt" TIMESTAMP WITH TIME ZONE, "lastModifiedByActorType" character varying(100), "lastModifiedByActorId" uuid, "lastModifiedByUserId" uuid, "projectId" uuid NOT NULL, "holidayCalendarId" uuid NOT NULL, "name" character varying(100) NOT NULL, "startsOn" character varying(100) NOT NULL, "endsOn" character varying(100) NOT NULL, "isFromCalendarLink" boolean NOT NULL DEFAULT false, "createdByUserId" uuid, CONSTRAINT "PK_37c854157e473c03ed4db80b151" PRIMARY KEY ("_id"))`,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_e499fdb82f2793fa914f8351b1" ON "Holiday" ("projectId") `,
    );
    await queryRunner.query(
      `CREATE INDEX "IDX_708e7aa4fcccd5909a2cdc99f9" ON "Holiday" ("holidayCalendarId", "startsOn") `,
    );
    await queryRunner.query(
      `ALTER TABLE "OnCallDutyPolicyScheduleLayer" ADD "holidayCalendarId" uuid`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertOnCallRule" ADD "workingHoursHolidayCalendarId" uuid`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertEpisodeOnCallRule" ADD "workingHoursHolidayCalendarId" uuid`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentOnCallRule" ADD "workingHoursHolidayCalendarId" uuid`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentEpisodeOnCallRule" ADD "workingHoursHolidayCalendarId" uuid`,
    );
    await queryRunner.query(
      `ALTER TABLE "HolidayCalendar" ADD CONSTRAINT "FK_eb3f8d6f960cf62da98bfd4a82d" FOREIGN KEY ("projectId") REFERENCES "Project"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "HolidayCalendar" ADD CONSTRAINT "FK_f45f924d2278fe671baf718565d" FOREIGN KEY ("createdByUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "Holiday" ADD CONSTRAINT "FK_e499fdb82f2793fa914f8351b13" FOREIGN KEY ("projectId") REFERENCES "Project"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "Holiday" ADD CONSTRAINT "FK_25e34144304bca8a9fed8cdfff1" FOREIGN KEY ("holidayCalendarId") REFERENCES "HolidayCalendar"("_id") ON DELETE CASCADE ON UPDATE NO ACTION`,
    );
    await queryRunner.query(
      `ALTER TABLE "Holiday" ADD CONSTRAINT "FK_ed5b1c458760e3052c2e8180e9e" FOREIGN KEY ("createdByUserId") REFERENCES "User"("_id") ON DELETE SET NULL ON UPDATE NO ACTION`,
    );
  }

  public async down(queryRunner: QueryRunner): Promise<void> {
    await queryRunner.query(
      `ALTER TABLE "Holiday" DROP CONSTRAINT "FK_ed5b1c458760e3052c2e8180e9e"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Holiday" DROP CONSTRAINT "FK_25e34144304bca8a9fed8cdfff1"`,
    );
    await queryRunner.query(
      `ALTER TABLE "Holiday" DROP CONSTRAINT "FK_e499fdb82f2793fa914f8351b13"`,
    );
    await queryRunner.query(
      `ALTER TABLE "HolidayCalendar" DROP CONSTRAINT "FK_f45f924d2278fe671baf718565d"`,
    );
    await queryRunner.query(
      `ALTER TABLE "HolidayCalendar" DROP CONSTRAINT "FK_eb3f8d6f960cf62da98bfd4a82d"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentEpisodeOnCallRule" DROP COLUMN "workingHoursHolidayCalendarId"`,
    );
    await queryRunner.query(
      `ALTER TABLE "IncidentOnCallRule" DROP COLUMN "workingHoursHolidayCalendarId"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertEpisodeOnCallRule" DROP COLUMN "workingHoursHolidayCalendarId"`,
    );
    await queryRunner.query(
      `ALTER TABLE "AlertOnCallRule" DROP COLUMN "workingHoursHolidayCalendarId"`,
    );
    await queryRunner.query(
      `ALTER TABLE "OnCallDutyPolicyScheduleLayer" DROP COLUMN "holidayCalendarId"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_708e7aa4fcccd5909a2cdc99f9"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_e499fdb82f2793fa914f8351b1"`,
    );
    await queryRunner.query(`DROP TABLE "Holiday"`);
    await queryRunner.query(
      `DROP INDEX "public"."IDX_e05e8b13965543b68eaa818b3a"`,
    );
    await queryRunner.query(
      `DROP INDEX "public"."IDX_6a1b9447b5a3f169c5f8b8d846"`,
    );
    await queryRunner.query(`DROP TABLE "HolidayCalendar"`);
  }
}
