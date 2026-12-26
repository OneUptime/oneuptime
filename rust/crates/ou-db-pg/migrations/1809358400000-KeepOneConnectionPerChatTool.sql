-- A project has one connection to each chat tool. This server took a second one when a project was
-- connected to another Mattermost server (#18628). OneUptime posts through the newest, which is
-- kept; the older ones are taken away here, and connecting no longer makes another one. The
-- notification rules and the members' own accounts stay: a member whose account is of an older
-- server connects it again in User Settings.
UPDATE public."WorkspaceProjectAuthToken" AS older
SET "deletedAt" = now(),
    "updatedAt" = now(),
    "version" = older."version" + 1
WHERE older."deletedAt" IS NULL
  AND EXISTS (
    SELECT 1 FROM public."WorkspaceProjectAuthToken" AS newer
    WHERE newer."projectId" = older."projectId"
      AND newer."workspaceType" = older."workspaceType"
      AND newer."deletedAt" IS NULL
      AND (newer."createdAt", newer."_id") > (older."createdAt", older."_id")
  );
