-- Since when telemetry waits to be stored that OneUptime has received, so that no monitor takes it
-- for missing (ou_workers::waiting_telemetry, #18654): a row for each place it waits in for more
-- than some seconds, such as the write-ahead log of a server. It counts until "counts_until".
CREATE TABLE IF NOT EXISTS public."ou_waiting_telemetry" (
    "holder" text PRIMARY KEY,
    "kind" text NOT NULL,
    "waiting_since" timestamp with time zone NOT NULL,
    "counts_until" timestamp with time zone NOT NULL
);
