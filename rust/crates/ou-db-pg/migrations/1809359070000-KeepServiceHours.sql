-- When a service is promised to work, for a service level objective and for a status page (#1599): the
-- windows (serviceHours, kept like the working hours of an on-call rule), the time zone whose clock they
-- are on, and a holiday calendar whose days are outside them.
-- All start empty, which is around the clock: every figure stays what it is until somebody sets them, and
-- the release before this one, which knows none of them, goes on as it does.
-- Deleting the calendar leaves its days in the service hours, like any other day.
-- Columns without a default are added without rewriting the table. A foreign key added NOT VALID holds up
-- nobody while it reads the rows.
ALTER TABLE public."ServiceLevelObjective"
    ADD COLUMN IF NOT EXISTS "serviceHours" jsonb,
    ADD COLUMN IF NOT EXISTS "serviceHoursTimezone" character varying(100),
    ADD COLUMN IF NOT EXISTS "serviceHoursHolidayCalendarId" uuid;

ALTER TABLE public."StatusPage"
    ADD COLUMN IF NOT EXISTS "serviceHours" jsonb,
    ADD COLUMN IF NOT EXISTS "serviceHoursTimezone" character varying(100),
    ADD COLUMN IF NOT EXISTS "serviceHoursHolidayCalendarId" uuid;

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'FK_abc8d511230d3252b08411a796f') THEN
        ALTER TABLE public."ServiceLevelObjective" ADD CONSTRAINT "FK_abc8d511230d3252b08411a796f" FOREIGN KEY ("serviceHoursHolidayCalendarId") REFERENCES public."HolidayCalendar"("_id") ON DELETE SET NULL NOT VALID;
    END IF;
END $$;
ALTER TABLE public."ServiceLevelObjective" VALIDATE CONSTRAINT "FK_abc8d511230d3252b08411a796f";

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'FK_121f8aa59fcb4ba4a2c76d8350e') THEN
        ALTER TABLE public."StatusPage" ADD CONSTRAINT "FK_121f8aa59fcb4ba4a2c76d8350e" FOREIGN KEY ("serviceHoursHolidayCalendarId") REFERENCES public."HolidayCalendar"("_id") ON DELETE SET NULL NOT VALID;
    END IF;
END $$;
ALTER TABLE public."StatusPage" VALIDATE CONSTRAINT "FK_121f8aa59fcb4ba4a2c76d8350e";
