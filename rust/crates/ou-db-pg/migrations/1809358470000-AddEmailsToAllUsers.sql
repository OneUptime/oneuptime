-- The emails that master admins send to everybody who has an account on the server
-- (ou_notifications::emails_to_all_users, #18864): what each says, how many people it went out to,
-- and why and until when it waits while the mail server takes no email.
CREATE TABLE IF NOT EXISTS public."ou_emails_to_all_users" (
    "id" uuid PRIMARY KEY,
    "asked_at" timestamp with time zone NOT NULL DEFAULT now(),
    "asked_by" uuid REFERENCES public."User" ("_id") ON DELETE SET NULL,
    "subject" text NOT NULL,
    "message" text NOT NULL,
    "sent" bigint NOT NULL DEFAULT 0,
    "waits" integer NOT NULL DEFAULT 0,
    "waits_because" text,
    "waits_until" timestamp with time zone,
    "ended_at" timestamp with time zone
);

-- Who has none of them yet, and who does not get one, with why. Whoever got it is not here any more.
CREATE TABLE IF NOT EXISTS public."ou_emails_to_all_users_readers" (
    "email_id" uuid NOT NULL REFERENCES public."ou_emails_to_all_users" ("id") ON DELETE CASCADE,
    "user_id" uuid NOT NULL REFERENCES public."User" ("_id") ON DELETE CASCADE,
    "state" text NOT NULL DEFAULT 'Waiting',
    "due_at" timestamp with time zone NOT NULL DEFAULT now(),
    "tries" integer NOT NULL DEFAULT 0,
    "why" text,
    PRIMARY KEY ("user_id", "email_id"),
    -- Finds whose turn is next.
    UNIQUE ("email_id", "state", "due_at", "user_id")
);
