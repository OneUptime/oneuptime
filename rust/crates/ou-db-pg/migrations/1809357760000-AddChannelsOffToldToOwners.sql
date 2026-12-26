-- The channels of each project (SMS, calls, WhatsApp, Telegram) that are off, once a message was held
-- back for it and the project's owners were told (#18245): by the switch of the project that turns
-- the channel on. Switched on, a channel is not here any more, and its owners hear of the next time.
CREATE TABLE IF NOT EXISTS public."ou_channels_off_told" (
    "project_id" uuid NOT NULL REFERENCES public."Project" ("_id") ON DELETE CASCADE,
    "switch" text NOT NULL,
    "told_at" timestamp with time zone NOT NULL DEFAULT now(),
    PRIMARY KEY ("project_id", "switch")
);
