-- The services that hold what people wrote to their company's AI tools: only a project's owners and
-- admins read them, unless the tool's connection lets everyone (ou_db_pg::ai_tool_services, #18638).
-- The conversations are kept as long as the project keeps its traces, and the rows of a removed
-- connection and of a deleted service are not. So a line here refers to neither by a foreign key,
-- and goes only with its project. "everyone" says that the connection let everyone read them when
-- its row was cleaned up.
CREATE TABLE IF NOT EXISTS public."ou_ai_tool_services" (
    "project_id" uuid NOT NULL REFERENCES public."Project" ("_id") ON DELETE CASCADE,
    "service_id" uuid NOT NULL,
    "connection_id" uuid,
    "everyone" boolean NOT NULL DEFAULT false,
    PRIMARY KEY ("project_id", "service_id")
);

INSERT INTO public."ou_ai_tool_services" ("project_id", "service_id", "connection_id")
SELECT "projectId", "serviceId", "_id"
FROM public."LlmObservabilityConnection"
WHERE "serviceId" IS NOT NULL
  AND "provider" IN ('claude-enterprise', 'microsoft-365-copilot')
ON CONFLICT DO NOTHING;

-- The services of connections whose rows are gone already. Such a service is told by the description
-- OneUptime gave it, which does not say what it was connected to. So each counts as a company
-- tool's: an AI provider's account brings in metrics alone, and who reads those does not change.
INSERT INTO public."ou_ai_tool_services" ("project_id", "service_id")
SELECT s."projectId", s."_id"
FROM public."Service" s
WHERE s."description" LIKE 'What the AI connection "%" brings in.'
  AND NOT EXISTS (
      SELECT 1 FROM public."LlmObservabilityConnection" c WHERE c."serviceId" = s."_id"
  )
ON CONFLICT DO NOTHING;

-- Where the row of the service is gone too, its traces alone tell of the connection. The server looks
-- through the traces of each project named here once (ou_ai::llm_connections::gone_tools), and takes
-- the project off.
CREATE TABLE IF NOT EXISTS public."ou_ai_tool_unread_projects" (
    "project_id" uuid PRIMARY KEY REFERENCES public."Project" ("_id") ON DELETE CASCADE,
    "tried_at" timestamptz
);

INSERT INTO public."ou_ai_tool_unread_projects" ("project_id")
SELECT "_id" FROM public."Project"
ON CONFLICT DO NOTHING;
