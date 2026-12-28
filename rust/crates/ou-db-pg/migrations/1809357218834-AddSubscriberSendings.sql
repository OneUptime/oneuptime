-- How far each notification to the subscribers of status pages has come (#18834). A run that ends
-- before everybody was told goes on from here, also on another server, and Retry sends it only to
-- those who were not. A row is there while a notification is sent, and after one that fell short.
CREATE TABLE IF NOT EXISTS public."ou_subscriber_sendings" (
    "id" uuid PRIMARY KEY,
    "project_id" uuid NOT NULL REFERENCES public."Project" ("_id") ON DELETE CASCADE,
    -- The notification: the record it is about, and the column that says how it stands.
    "record_table" text NOT NULL,
    "status_column" text NOT NULL,
    "record_id" uuid NOT NULL,
    -- 1 when it is first sent, and one more with each Retry.
    "round" integer NOT NULL DEFAULT 1,
    -- For each status page how far it has come, and what was sent there.
    "progress" jsonb NOT NULL DEFAULT '{}',
    -- The turns in a row that told nobody and were cut off or could not go on.
    "tries" integer NOT NULL DEFAULT 1,
    -- The turn that has it, until "free_at". From then on any other may take it.
    "holder" uuid,
    "free_at" timestamp with time zone NOT NULL DEFAULT now(),
    "ended_at" timestamp with time zone,
    "created_at" timestamp with time zone NOT NULL DEFAULT now(),
    UNIQUE ("record_table", "status_column", "record_id")
);
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_ou_subscriber_sendings_project"
    ON public."ou_subscriber_sendings" ("project_id");

-- The messages of such a notification that failed, and the round they failed in: the next one
-- sends them once more.
CREATE TABLE IF NOT EXISTS public."ou_subscriber_messages_missed" (
    "sending_id" uuid NOT NULL
        REFERENCES public."ou_subscriber_sendings" ("id") ON DELETE CASCADE,
    "page_id" uuid NOT NULL,
    "subscriber_id" uuid NOT NULL,
    "channel" text NOT NULL,
    "round" integer NOT NULL,
    PRIMARY KEY ("sending_id", "page_id", "subscriber_id", "channel")
);
