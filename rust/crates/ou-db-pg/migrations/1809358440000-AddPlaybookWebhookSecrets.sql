-- What the webhooks of a playbook are signed with (ou_domain_platform::security_playbook_webhook,
-- #18751): a secret for each Send a webhook step, encrypted, and in no field of the playbook.
CREATE TABLE IF NOT EXISTS public."ou_playbook_webhook_secrets" (
    "_id" uuid PRIMARY KEY,
    "playbook_id" uuid NOT NULL
        REFERENCES public."SecurityPlaybook" ("_id") ON DELETE CASCADE,
    "step_id" text NOT NULL,
    "secret" text NOT NULL,
    "shown_at" timestamp with time zone,
    UNIQUE ("playbook_id", "step_id")
);
