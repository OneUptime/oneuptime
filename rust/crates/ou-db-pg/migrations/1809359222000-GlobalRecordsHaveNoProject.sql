-- A probe, a Runner, an AI agent or an LLM provider that serves every project has no project.
-- Builds of main from 12 to 17 December 2026, and no release, let a project mark one of its own as
-- such a one. It is that project's alone: it loses the mark, and a probe leaves the monitors,
-- devices and sites of the other projects. "updatedAt" stays, as nobody edited the rows.
DELETE FROM public."MonitorProbe" given
USING public."Probe" probe
WHERE probe."_id" = given."probeId"
  AND probe."isGlobalProbe"
  AND probe."projectId" <> given."projectId";

UPDATE public."NetworkDevice" device
SET "probeId" = NULL
FROM public."Probe" probe
WHERE probe."_id" = device."probeId"
  AND probe."isGlobalProbe"
  AND probe."projectId" <> device."projectId";

UPDATE public."NetworkSite" site
SET "probeId" = NULL
FROM public."Probe" probe
WHERE probe."_id" = site."probeId"
  AND probe."isGlobalProbe"
  AND probe."projectId" <> site."projectId";

UPDATE public."Probe" SET "isGlobalProbe" = false
WHERE "isGlobalProbe" AND "projectId" IS NOT NULL;

UPDATE public."Runner" SET "isGlobalRunner" = false
WHERE "isGlobalRunner" AND "projectId" IS NOT NULL;

UPDATE public."AIAgent" SET "isGlobalAIAgent" = false
WHERE "isGlobalAIAgent" AND "projectId" IS NOT NULL;

UPDATE public."LlmProvider" SET "isGlobalLlm" = false
WHERE "isGlobalLlm" AND "projectId" IS NOT NULL;
