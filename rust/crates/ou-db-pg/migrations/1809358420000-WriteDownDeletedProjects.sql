-- Which projects were deleted, for the job that deletes what ClickHouse and the blob store keep
-- of them (ou_telemetry_jobs::deleted_projects, #18676). The database writes it down itself, in
-- the transaction that deletes the project: a project also goes with its reseller, by the rule
-- of its foreign key, where no code of the server runs.
CREATE TABLE IF NOT EXISTS public."ou_deleted_projects" (
    "project_id" uuid PRIMARY KEY,
    "deleted_at" timestamp with time zone NOT NULL DEFAULT now(),
    -- When the job last found nothing of it anywhere; empty while it may still find something.
    "empty_at" timestamp with time zone
);

CREATE OR REPLACE FUNCTION public."ou_write_down_deleted_project"() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO public."ou_deleted_projects" ("project_id") VALUES (OLD."_id")
    ON CONFLICT ("project_id") DO UPDATE SET "deleted_at" = now(), "empty_at" = NULL;
    RETURN OLD;
END;
$$;

DROP TRIGGER IF EXISTS "ou_write_down_deleted_project" ON public."Project";
CREATE TRIGGER "ou_write_down_deleted_project" AFTER DELETE ON public."Project"
    FOR EACH ROW EXECUTE FUNCTION public."ou_write_down_deleted_project"();

-- The projects deleted before this, as far as they were written down: where OneUptime is sold.
INSERT INTO public."ou_deleted_projects" ("project_id", "deleted_at")
SELECT gone."projectId", min(gone."projectDeletedAt")
FROM public."DeletedProject" gone
WHERE NOT EXISTS (SELECT 1 FROM public."Project" project WHERE project."_id" = gone."projectId")
GROUP BY gone."projectId"
ON CONFLICT ("project_id") DO NOTHING;
