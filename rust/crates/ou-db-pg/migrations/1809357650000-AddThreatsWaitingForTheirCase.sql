-- The threats in a project's logs and the alerts of its connected products that wait to open their
-- security case (ou_domain_platform::security_threats_waiting, #17771): a line for each log source
-- and each connection, from which the most severe go first.
CREATE TABLE IF NOT EXISTS public."ou_threats_waiting" (
    "source_id" uuid NOT NULL,
    "fingerprint" text NOT NULL,
    "project_id" uuid NOT NULL,
    "severity" integer NOT NULL,
    "place" bigint GENERATED ALWAYS AS IDENTITY,
    "arrived_at" timestamp with time zone NOT NULL DEFAULT now(),
    "taken_at" timestamp with time zone,
    "tries" integer NOT NULL DEFAULT 0,
    "signal" text NOT NULL,
    PRIMARY KEY ("source_id", "fingerprint")
);
