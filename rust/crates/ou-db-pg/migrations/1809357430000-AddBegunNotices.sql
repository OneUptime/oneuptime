-- The notices that were begun and are not with everyone yet: a status page's report, the reminder
-- before a maintenance, a cloud cost report (ou_workers::begun_notices, #17781). A run that could
-- not make one, or that ended before its last reader, leaves it to the next run.
CREATE TABLE IF NOT EXISTS public."ou_begun_notices" (
    "id" bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    "kind" text NOT NULL,
    -- The status page, the maintenance or the cloud cost report.
    "about" uuid NOT NULL,
    "due_at" timestamp with time zone NOT NULL,
    "began_at" timestamp with time zone NOT NULL,
    -- When the one before it was due, if that one never reached everyone.
    "given_up_due_at" timestamp with time zone,
    -- When a run last took it up.
    "tried_at" timestamp with time zone,
    CONSTRAINT "ou_begun_notices_about" UNIQUE ("kind", "about")
);

-- Whom such a notice was sent to: noted before it is sent, so that nobody is sent it twice.
CREATE TABLE IF NOT EXISTS public."ou_begun_notice_readers" (
    "notice_id" bigint NOT NULL REFERENCES public."ou_begun_notices" ("id") ON DELETE CASCADE,
    "reader" text NOT NULL,
    -- What kept it from them. NULL: they were sent it.
    "problem" text,
    PRIMARY KEY ("notice_id", "reader")
);

-- The last report of each status page that did not reach everyone, and why: what the page's
-- Email Reports card says.
CREATE TABLE IF NOT EXISTS public."ou_undelivered_reports" (
    "status_page_id" uuid PRIMARY KEY,
    "due_at" timestamp with time zone NOT NULL,
    "problem" text NOT NULL,
    -- When it was given up, because the next report was due.
    "given_up_at" timestamp with time zone
);
