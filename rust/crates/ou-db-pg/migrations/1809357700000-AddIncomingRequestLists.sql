-- On a server without Valkey, requests that Incoming Request monitors received wait here for their
-- turn (ou_monitor::incoming_request_stores, #17510): a row for the list of each monitor, by the
-- hash of its key, and one for each request in it.
CREATE TABLE IF NOT EXISTS public."ou_incoming_request_lists" (
    "secret_key_hash" text PRIMARY KEY,
    "waiting" bigint NOT NULL DEFAULT 0,
    "bytes" bigint NOT NULL DEFAULT 0,
    "skipped_over_limit" bigint NOT NULL DEFAULT 0,
    "skipped_after_failures" bigint NOT NULL DEFAULT 0,
    "skipped_over_request_limit" bigint NOT NULL DEFAULT 0,
    "skipped_over_byte_limit" bigint NOT NULL DEFAULT 0,
    "request_limit" bigint NOT NULL DEFAULT 0,
    "byte_limit" bigint NOT NULL DEFAULT 0,
    "expires_at" timestamp with time zone NOT NULL
);

CREATE TABLE IF NOT EXISTS public."ou_incoming_requests" (
    "secret_key_hash" text NOT NULL
        REFERENCES public."ou_incoming_request_lists" ("secret_key_hash") ON DELETE CASCADE,
    "place" bigint GENERATED ALWAYS AS IDENTITY,
    "request_id" text NOT NULL,
    "payload" text NOT NULL,
    "failures" bigint NOT NULL DEFAULT 0,
    PRIMARY KEY ("secret_key_hash", "request_id"),
    UNIQUE ("secret_key_hash", "place")
);
