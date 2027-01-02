-- Which project each key is of that senders present to OneUptime: the keys of its monitors, its
-- workflows and its telemetry, the links of its forms and the names that it chose for the email
-- addresses of monitors (ou_db_pg::presented_keys). It is written when a record is given a key, and
-- stays when the record gives the key up, by a reset or with the record or its project: whoever
-- still sends with that key then reaches nobody, and not another project that took the key. So
-- "project_id" refers to no "Project" that has to be there.
-- The keys of before this release are written down by the job PresentedKeys:ProtectAtRest, as they
-- have to be decrypted for it.
-- A row is kept for good. Nobody tells OneUptime when the last sender of an old key has stopped,
-- and a monitor's agent or a web page may go on with one for years. It is a hash and an ID.
-- "key_hash" is an HMAC keyed by the key itself. ENCRYPTION_SECRET has no part in it, or the keys
-- that were given up would be forgotten when that is changed.
CREATE TABLE IF NOT EXISTS public."ou_presented_keys" (
    "key_hash" text PRIMARY KEY,
    "project_id" uuid NOT NULL,
    "written_at" timestamp with time zone NOT NULL DEFAULT now()
);
