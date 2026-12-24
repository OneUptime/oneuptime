-- The approvals that workflows without a Valkey wait for (ou_workflow::PgApprovalStorage). A
-- server made this table itself when the first approval was asked for (#17011), so it may be there.
CREATE TABLE IF NOT EXISTS public."ou_workflow_approvals" (
    "key" text PRIMARY KEY,
    "value" text NOT NULL,
    "expires_at" timestamp with time zone NOT NULL
);
