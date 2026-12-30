-- The schedule that each workflow with the Schedule trigger runs by, and when it runs next
-- (ou_workflow::kept_schedules, #17506), so that a time that passes while no server works is made up
-- for, and a schedule that can no longer be read leaves the workflow the one it had.
CREATE TABLE IF NOT EXISTS public."ou_workflow_schedules" (
    "workflow_id" uuid PRIMARY KEY,
    -- The last one that could be read, with its variables filled in. None where none could.
    "schedule" text,
    -- The first of its times that the workflow has not run for yet.
    "next_run_at" timestamp with time zone,
    -- Why the schedule as it is saved now cannot be read, as the workflow's logs say.
    "unread" text
);
