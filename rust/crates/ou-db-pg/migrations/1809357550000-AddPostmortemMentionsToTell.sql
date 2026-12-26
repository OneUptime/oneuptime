-- Whom an editing session of a postmortem mentioned for the first time, from the moment the session
-- is closed until they are told (ou_realtime::postmortem, #17819): a line for each person who
-- mentioned somebody. Whoever tells them takes the line first, so nobody is told twice.
CREATE TABLE IF NOT EXISTS public."ou_postmortem_mentions" (
    "id" bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    "project_id" uuid NOT NULL,
    "incident_id" uuid NOT NULL,
    -- Who mentioned them, when one person can be named.
    "mentioned_by" uuid,
    "people" uuid[] NOT NULL,
    -- The words around the first of the mentions.
    "context" text NOT NULL,
    "written_at" timestamp with time zone NOT NULL DEFAULT now()
);
