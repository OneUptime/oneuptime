-- When a workflow started failing (Workflow.failingSince), and when a run of it went well again
-- (Workflow.workedAgainAt, not in the model), so its owners are told once of each (#14848,
-- ou_workers::executors::workflow_failing). Empty for the workflows of before this release: the
-- next run of one that fails is the first that its owners are told of.
-- A nullable column with no default is added without rewriting the table.
ALTER TABLE public."Workflow"
    ADD COLUMN IF NOT EXISTS "failingSince" timestamp with time zone,
    ADD COLUMN IF NOT EXISTS "workedAgainAt" timestamp with time zone;
