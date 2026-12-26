-- Who has a notice that OneUptime owes people (ou_db_pg::owed_notices): its job runs again until
-- everybody has it, and tells nobody a second time. A row is written before its reader is told, and
-- taken away again when nothing took the message. No try reaches a reader who is not told: their
-- project is blocked, or their address is none. Rows go once the notice is long over.
CREATE TABLE IF NOT EXISTS public."ou_notice_readers" (
    "notice" text NOT NULL,
    "reader" text NOT NULL,
    "is_told" boolean NOT NULL DEFAULT true,
    "told_at" timestamp with time zone NOT NULL DEFAULT now(),
    PRIMARY KEY ("notice", "reader")
);
