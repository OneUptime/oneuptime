-- What finds the summaries of a person's held pages, those that are due, and the pages that one of
-- them stands for (#14381). An index that was left half built is built again.
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ou_page_summaries_person";
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_ou_page_summaries_person"
    ON public."ou_page_summaries" ("user_id", "project_id", "channel");

DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ou_page_summaries_due";
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_ou_page_summaries_due"
    ON public."ou_page_summaries" ("due_at") WHERE "ended_at" IS NULL;

DROP INDEX CONCURRENTLY IF EXISTS public."IDX_ou_held_notifications_summary";
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_ou_held_notifications_summary"
    ON public."ou_held_notifications" ("summary_id");
