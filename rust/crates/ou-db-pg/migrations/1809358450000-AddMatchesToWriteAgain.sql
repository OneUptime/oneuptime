-- The detection rules and threat intel feeds whose last run could not write all it matched
-- (ou_domain_platform::security_kept_matches, #18740): the events it judges again, when it was
-- first tried and last, and how often. What a run gave up on, and when, is kept for a day, for
-- which its rule's or feed's row says so.
CREATE TABLE IF NOT EXISTS public."ou_matches_to_write_again" (
    "source_id" uuid PRIMARY KEY,
    "project_id" uuid NOT NULL REFERENCES public."Project" ("_id") ON DELETE CASCADE,
    "judged_from" timestamp with time zone NOT NULL,
    "judged_until" timestamp with time zone NOT NULL,
    "first_tried_at" timestamp with time zone NOT NULL,
    "last_tried_at" timestamp with time zone NOT NULL,
    "tries" integer NOT NULL,
    "gave_up_at" timestamp with time zone,
    "gave_up_on" text
);
