-- When a Data Security issue opened last (DataSecurityIssue.openedAt, not in the model): the case,
-- the alert and the incident it started since are its own, so one that becomes worse a second time
-- while it is open starts none again (#20437). An issue that is open already has none: what it
-- starts when it becomes worse counts from then. A nullable column with no default is added
-- without rewriting the table.
ALTER TABLE public."DataSecurityIssue"
    ADD COLUMN IF NOT EXISTS "openedAt" timestamp with time zone;
