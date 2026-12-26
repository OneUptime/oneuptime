-- A cloud connection of a project whose plan has no telemetry is asked again a day later. So was
-- one whose plan could not be read, because the database failed for a moment as its read started
-- (#18818). Which of the two it was is not kept, so each connection that says so is due now: its
-- read asks for the plan again, and it waits a day only where the plan really has no telemetry.
UPDATE public."CloudConnection"
SET "nextPullAt" = now()
WHERE "lastError" = 'Cloud connections are not part of this project''s plan, or telemetry ingestion is turned off.'
  AND "nextPullAt" > now()
  AND "deletedAt" IS NULL;
