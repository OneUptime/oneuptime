-- When the health of a data check last changed (DataCheck.healthChangedAt, not in the model): an
-- issue about the check that somebody dismissed is told of again once this is later than the
-- dismissal (#14495, ou_domain_platform::data_observability::issue_dismissals). Empty for the
-- checks of before this release until their health changes: nothing about them was dismissed yet.
-- A nullable column with no default is added without rewriting the table.
ALTER TABLE public."DataCheck"
    ADD COLUMN IF NOT EXISTS "healthChangedAt" timestamp with time zone;
