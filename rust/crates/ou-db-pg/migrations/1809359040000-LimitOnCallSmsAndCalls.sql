-- How many SMS messages and calls an alert storm sends to one person (#14381). A project that
-- turns the limit on says how many a person gets within how many minutes: further ones are held,
-- and one summary goes out in their place. Off until somebody turns it on.
ALTER TABLE public."Project"
    ADD COLUMN IF NOT EXISTS "limitOnCallSmsAndCalls" boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS "onCallSmsLimit" integer NOT NULL DEFAULT 10,
    ADD COLUMN IF NOT EXISTS "onCallPhoneCallLimit" integer NOT NULL DEFAULT 5,
    ADD COLUMN IF NOT EXISTS "onCallLimitMinutes" integer NOT NULL DEFAULT 5,
    ADD COLUMN IF NOT EXISTS "onCallLimitExemptSeverityIds" jsonb;

-- The summaries that go out in place of the SMS messages, or the calls, held for a person of a
-- project (ou_domain_incidents::live_notifications::held). What is held joins the one that takes
-- more, that no server has begun, and of which nothing went out yet. The job that runs every
-- minute sends it once it is due: when that fails, or its server stops, it is due again a little
-- later. It ends once nothing waits for it.
-- "begun_at" is since when servers have been at it without coming to the end of a try.
CREATE TABLE IF NOT EXISTS public."ou_page_summaries" (
    "id" uuid PRIMARY KEY,
    "project_id" uuid NOT NULL REFERENCES public."Project" ("_id") ON DELETE CASCADE,
    "user_id" uuid NOT NULL REFERENCES public."User" ("_id") ON DELETE CASCADE,
    "channel" text NOT NULL,
    "takes_more" boolean NOT NULL DEFAULT true,
    "due_at" timestamp with time zone NOT NULL,
    "begun_at" timestamp with time zone,
    "sent_at" timestamp with time zone,
    "ended_at" timestamp with time zone
);

-- Which notifications each of them stands for. The message that told of them is logged with one
-- of them, "sent_with": what its provider reports of it later is so of all it told of.
CREATE TABLE IF NOT EXISTS public."ou_held_notifications" (
    "notification_id" uuid PRIMARY KEY
        REFERENCES public."UserOnCallLogTimeline" ("_id") ON DELETE CASCADE,
    "summary_id" uuid NOT NULL REFERENCES public."ou_page_summaries" ("id") ON DELETE CASCADE,
    "sent_with" uuid
);
