-- The code host's own id of a connected repository (GitHub's, Forgejo's and Gitea's
-- `repository.id`), kept by the server so renaming or transferring a repository on its host
-- updates the existing row instead of losing webhooks or creating a duplicate (#21722).
-- A nullable column with no default is added without rewriting the table.
ALTER TABLE public."CodeRepository"
    ADD COLUMN IF NOT EXISTS "codeHostRepositoryId" text;
