-- On a server without Valkey, what the next server needs when this one is killed is kept here and
-- not in its memory (ou_db_pg::kept_values, #17552): a value under the key it would have in
-- Valkey, until its time is over.
CREATE TABLE IF NOT EXISTS public."ou_kept_values" (
    "key" text PRIMARY KEY,
    "value" text NOT NULL,
    "expires_at" timestamp with time zone NOT NULL
);
