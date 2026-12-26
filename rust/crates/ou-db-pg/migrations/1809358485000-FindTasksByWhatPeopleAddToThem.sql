-- The turns of tasks in Code whose request holds an exception, a monitor, or the logs or a profile
-- of a service, by their task: a task is read by those who may read what was added to it (#18916,
-- `ai_run_privacy::ADDED_ENTRIES`). An index left half built is built again.
DROP INDEX CONCURRENTLY IF EXISTS public."IDX_AI_RUN_TASK_NAMES_ADDED";
CREATE INDEX CONCURRENTLY IF NOT EXISTS "IDX_AI_RUN_TASK_NAMES_ADDED"
    ON public."AIRun" ((COALESCE("codeTaskId", "_id")))
    WHERE "taskContext" @? '$.request.context[*] ? (@.type == "Exception" || @.type == "Monitor" || @.type == "Logs" || @.type == "Profile")';
