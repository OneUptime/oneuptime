-- What each card recharge of a project's prepaid balance was for, written before the payment
-- provider is asked to charge it, so that one that was paid is added to its balance exactly once
-- whatever happens in between (ou_ee::pg_billing::balance_recharges, #18233). The rows are a
-- record of money: they are kept, and they are in every backup.
CREATE TABLE IF NOT EXISTS public."ou_balance_recharges" (
    "id" uuid PRIMARY KEY,
    "project_id" uuid NOT NULL,
    "balance" text NOT NULL,
    "amount_in_cents" bigint NOT NULL,
    "customer_id" text NOT NULL,
    "invoice_id" text,
    "started_at" timestamp with time zone NOT NULL DEFAULT now(),
    -- Until then somebody is charging it, or finding out what became of it.
    "busy_until" timestamp with time zone NOT NULL,
    -- When it was added to the balance.
    "credited_at" timestamp with time zone,
    -- When it was known what became of it: added to the balance, or taken back.
    "settled_at" timestamp with time zone,
    -- One recharge of a balance is open at a time, on every server.
    CONSTRAINT "ou_balance_recharges_one_open"
        EXCLUDE USING btree ("project_id" WITH =, "balance" WITH =) WHERE ("settled_at" IS NULL)
);
