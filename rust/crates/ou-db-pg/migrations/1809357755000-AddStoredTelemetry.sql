-- Up to when each server has stored the telemetry that it received, said every few seconds, so that
-- no detection rule, threat intel feed or scan reads past what still waits to be stored
-- (ou_workers::stored_telemetry, #18855). "moved_at" is when what had waited there was last found
-- stored.
CREATE TABLE IF NOT EXISTS public."ou_stored_telemetry" (
    "holder" text PRIMARY KEY,
    "stored_up_to" timestamp with time zone NOT NULL,
    "told_at" timestamp with time zone NOT NULL,
    "moved_at" timestamp with time zone,
    "counts_until" timestamp with time zone NOT NULL
);

-- When something arrived that a detection rule or a threat intel feed never looked at, as it was
-- stored after they had gone on. Its page says so for a day.
CREATE TABLE IF NOT EXISTS public."ou_unjudged_arrivals" (
    "reader" uuid PRIMARY KEY,
    "arrived_from" timestamp with time zone NOT NULL,
    "arrived_until" timestamp with time zone NOT NULL
);
