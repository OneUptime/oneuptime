-- On a server without Valkey, a copy of what it counts and lists in its own memory is kept here,
-- with which the next process goes on (ou_db_pg::copied_values, #17579): what a key of Valkey
-- would hold, as JSON, until its time is over.
CREATE TABLE IF NOT EXISTS public."ou_copied_values" (
    "key" text PRIMARY KEY,
    "value" text NOT NULL,
    "expires_at" timestamp with time zone NOT NULL
);
